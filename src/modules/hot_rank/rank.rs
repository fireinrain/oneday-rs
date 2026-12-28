//! 三平台热榜抓取与快照戳（对齐 `app/data/rank_fetcher.py` 的热榜部分）。
use chrono::Timelike;
use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::state::AppState;

use super::store;

pub const SOURCES: [&str; 3] = ["ths", "dfcf", "tgb"];

pub fn source_label(s: &str) -> &'static str {
    match s {
        "ths" => "同花顺",
        "dfcf" => "东方财富",
        "tgb" => "淘股吧",
        _ => "",
    }
}

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";

fn as_i64(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|x| x as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn as_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn as_text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// 当前快照戳：25 分钟粒度 `YYYYMMDDHHMM`，分钟对齐到 00/25/50。
pub fn snapshot_ts() -> String {
    let now = crate::time::now_cn();
    let minute = (chrono::Timelike::minute(&now) / 25) * 25;
    now.with_minute(minute)
        .and_then(|x| x.with_second(0))
        .and_then(|x| x.with_nanosecond(0))
        .unwrap_or(now)
        .format("%Y%m%d%H%M")
        .to_string()
}

async fn get_json(
    state: &AppState,
    url: &str,
    params: &[(&str, String)],
    post_body: Option<&Value>,
    referer: Option<&str>,
) -> Result<Value, String> {
    let tries = state.config.fetch_retry.max(1);
    let mut last = String::new();
    for attempt in 0..tries {
        let mut req = state
            .http
            .get(url)
            .query(params)
            .header("User-Agent", UA)
            .timeout(std::time::Duration::from_secs(state.config.fetch_timeout));
        if let Some(r) = referer {
            req = req.header("Referer", r);
        }
        if let Some(body) = post_body {
            req = state
                .http
                .post(url)
                .header("User-Agent", UA)
                .header("Referer", referer.unwrap_or("https://www.tgb.cn/"))
                .timeout(std::time::Duration::from_secs(state.config.fetch_timeout))
                .json(body);
        }
        let res = async {
            let r = req
                .send()
                .await
                .map_err(|e| crate::error::format_reqwest_error(&e))?;
            let r = r
                .error_for_status()
                .map_err(|e| crate::error::format_reqwest_error(&e))?;
            r.json::<Value>()
                .await
                .map_err(|e| crate::error::format_reqwest_error(&e))
        }
        .await;
        match res {
            Ok(v) => return Ok(v),
            Err(e) => {
                last = e;
                if attempt + 1 < tries {
                    tokio::time::sleep(std::time::Duration::from_secs(attempt as u64 + 1)).await;
                }
            }
        }
    }
    Err(format!("热榜抓取失败 {url}: {last}"))
}

/// 同花顺热股榜（普通列表），按 display_order 排序。
pub async fn fetch_ths(state: &AppState, limit: i64) -> Result<Vec<Value>, String> {
    let v = get_json(
        state,
        "https://dq.10jqka.com.cn/fuyao/hot_list_data/out/hot_list/v1/stock",
        &[
            ("list_type", "normal".to_string()),
            ("stock_type", "a".to_string()),
            ("type", "hour".to_string()),
        ],
        None,
        Some("https://eq.10jqka.com.cn/"),
    )
    .await?;
    let list = v
        .get("data")
        .and_then(|d| d.get("stock_list"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<Value> = Vec::new();
    for item in list {
        if out.len() as i64 >= limit.max(0) {
            break;
        }
        let code = item
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if code.is_empty() || crate::codes::is_bj_code(&code) {
            continue;
        }
        let rate = as_text(item.get("rate"));
        let pct = as_f64(item.get("rise_and_fall"));
        let rank = as_i64(item.get("order"))
            .or_else(|| as_i64(item.get("display_order")))
            .unwrap_or(out.len() as i64 + 1);
        let hrc = as_i64(item.get("hot_rank_chg")).unwrap_or(0);
        out.push(json!({
            "rank": rank, "code": code,
            "name": item.get("name").and_then(Value::as_str).unwrap_or("").trim(),
            "rate": rate, "pct": pct, "rank_chg": hrc, "hot_rank_chg": hrc,
        }));
    }
    if out.is_empty() {
        return Err("同花顺热榜无数据".into());
    }
    Ok(out)
}

/// 东方财富人气榜（POST）。
pub async fn fetch_dfcf(state: &AppState, limit: i64) -> Result<Vec<Value>, String> {
    let body = json!({
        "appId": "appId01",
        "globalId": "786e4c21-70dc-435a-93bb-38",
        "marketType": "",
        "pageNo": 1,
        "pageSize": 100,
    });
    let v = get_json(
        state,
        "https://emappdata.eastmoney.com/stockrank/getAllCurrentList",
        &[],
        Some(&body),
        Some("https://guba.eastmoney.com/"),
    )
    .await?;
    let items = v
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<Value> = Vec::new();
    for item in items {
        if out.len() as i64 >= limit.max(0) {
            break;
        }
        let sc = item.get("sc").and_then(Value::as_str).unwrap_or("");
        if sc.len() < 8 {
            continue;
        }
        let code = &sc[sc.len() - 6..];
        if crate::codes::is_bj_code(code) {
            continue;
        }
        out.push(json!({
            "rank": as_i64(item.get("rk")).unwrap_or(0),
            "code": code,
            "name": "",
            "rate": null,
            "pct": null,
            "rank_chg": as_i64(item.get("rc")).or_else(|| as_i64(item.get("hisRc"))).unwrap_or(0),
            "hot_rank_chg": null,
        }));
    }
    if out.is_empty() {
        return Err("东方财富人气榜无数据".into());
    }
    Ok(out)
}

/// 淘股吧符号 `sh600630` → 6 位代码。
pub fn tgb_symbol_to_code(symbol: &str) -> String {
    let up = symbol.to_uppercase();
    let bytes = up.as_bytes();
    let mut i = 0;
    while i + 8 <= bytes.len() {
        if bytes[i].is_ascii_alphabetic()
            && bytes[i + 1].is_ascii_alphabetic()
            && bytes[i + 2..i + 8].iter().all(u8::is_ascii_digit)
        {
            return up[i + 2..i + 8].to_string();
        }
        i += 1;
    }
    let trimmed = symbol.trim();
    if trimmed.chars().count() >= 6 {
        trimmed.chars().skip(trimmed.chars().count() - 6).collect()
    } else {
        String::new()
    }
}

/// 淘股吧人气榜（当日股票榜）。
pub async fn fetch_taoguba(state: &AppState, limit: i64) -> Result<Vec<Value>, String> {
    let v = get_json(
        state,
        "https://www.tgb.cn/new/nrnt/getNoticeStock",
        &[("type", "H".to_string())],
        None,
        Some("https://www.tgb.cn/new/nrnt/toPopularityBoard?type=SP"),
    )
    .await?;
    let status = v
        .get("status")
        .map(|x| match x {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
            _ => false,
        })
        .unwrap_or(false);
    let dto = v
        .get("dto")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !status || dto.is_empty() {
        return Err(format!(
            "接口返回异常: {}",
            v.get("errorMessage").and_then(Value::as_str).unwrap_or("")
        ));
    }
    let mut out: Vec<Value> = Vec::new();
    for it in dto {
        let code = tgb_symbol_to_code(it.get("fullCode").and_then(Value::as_str).unwrap_or(""));
        if code.is_empty() || crate::codes::is_bj_code(&code) {
            continue;
        }
        let name = it
            .get("stockName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if name.is_empty() {
            continue;
        }
        out.push(json!({
            "rank": as_i64(it.get("ranking")).unwrap_or(out.len() as i64 + 1),
            "code": code,
            "name": name,
            "rate": format!("{}", it.get("popularValue").and_then(Value::as_i64).unwrap_or(0)),
            "pct": null,
            "rank_chg": 0,
            "hot_rank_chg": as_i64(it.get("continuenum")).unwrap_or(0),
        }));
        if out.len() as i64 >= limit {
            break;
        }
    }
    if out.is_empty() {
        return Err("淘股吧热榜无数据".into());
    }
    Ok(out)
}

/// 用腾讯批量行情补齐 price；pct 缺失的平台也一并补齐，名称缺失补全。
async fn enrich_quotes(state: &AppState, rows: &mut [Value]) {
    let codes: Vec<String> = rows
        .iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    if codes.is_empty() {
        return;
    }
    let quote = crate::modules::watch::quotes::fetch_quotes(&state.http, &codes).await;
    for r in rows.iter_mut() {
        let Some(obj) = r.as_object_mut() else {
            continue;
        };
        let code = obj
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let Some(q) = quote.get(&code) else { continue };
        if obj.get("price").map(Value::is_null).unwrap_or(true) {
            if let Some(p) = q.get("price") {
                obj.insert("price".into(), p.clone());
            }
        }
        if obj.get("pct").map(Value::is_null).unwrap_or(true) {
            if let Some(p) = q.get("pct") {
                obj.insert("pct".into(), p.clone());
            }
        }
        let no_name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::is_empty)
            .unwrap_or(true);
        if no_name {
            if let Some(n) = q.get("name").and_then(Value::as_str) {
                obj.insert("name".into(), Value::from(n));
            }
        }
    }
}

/// 抓取三平台实时热榜；某平台失败不影响其他平台。
pub async fn fetch_all(state: &AppState, limit: i64) -> Map<String, Value> {
    let mut result = Map::new();
    for source in SOURCES {
        let fetched = match source {
            "ths" => fetch_ths(state, limit).await,
            "dfcf" => fetch_dfcf(state, limit).await,
            "tgb" => fetch_taoguba(state, limit).await,
            _ => Ok(Vec::new()),
        };
        match fetched {
            Ok(rows) => {
                let mut rows: Vec<Value> = rows
                    .into_iter()
                    .filter(|r| {
                        !r.get("code")
                            .and_then(Value::as_str)
                            .map(crate::codes::is_bj_code)
                            .unwrap_or(false)
                    })
                    .collect();
                enrich_quotes(state, &mut rows).await;
                result.insert(source.to_string(), Value::Array(rows));
            }
            Err(e) => {
                tracing::warn!("热榜 {source} 抓取失败：{}", &e[..e.len().min(150)]);
                result.insert(source.to_string(), Value::Null);
            }
        }
    }
    result
}

/// 抓取三平台最新热榜并落库为一个小时候数，返回各平台条数。
pub async fn capture_snapshot(state: &AppState, limit: i64) -> Value {
    let ts = snapshot_ts();
    let time = crate::time::now_cn().format("%Y-%m-%d %H:%M").to_string();
    let fetched = fetch_all(state, limit).await;
    let mut counts: Map<String, Value> = Map::new();
    for (source, rows) in fetched {
        let prepared: Vec<RowMap> = match &rows {
            Value::Array(items) => items
                .iter()
                .filter_map(|r| r.as_object())
                .map(|r| {
                    let mut m = RowMap::new();
                    m.insert("snap_ts".into(), Value::from(ts.clone()));
                    m.insert("source".into(), Value::from(source.clone()));
                    for k in [
                        "rank",
                        "name",
                        "rate",
                        "price",
                        "pct",
                        "rank_chg",
                        "hot_rank_chg",
                    ] {
                        m.insert(k.to_string(), r.get(k).cloned().unwrap_or(Value::Null));
                    }
                    m.insert(
                        "code".into(),
                        Value::from(
                            r.get("code")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        ),
                    );
                    m
                })
                .collect(),
            _ => Vec::new(),
        };
        let saved = if prepared.is_empty() {
            0
        } else {
            store::save_snapshot(state, &prepared).await.unwrap_or(0)
        };
        counts.insert(source, Value::from(saved));
    }
    let mut out = Map::new();
    out.insert("ts".into(), Value::from(ts));
    out.insert("time".into(), Value::from(time));
    for (k, v) in counts {
        out.insert(k, v);
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tgb_symbols() {
        assert_eq!(tgb_symbol_to_code("sh600630"), "600630");
        assert_eq!(tgb_symbol_to_code("SZ301251"), "301251");
        assert_eq!(tgb_symbol_to_code("8xxxxx"), "8xxxxx");
        assert_eq!(tgb_symbol_to_code("600000"), "600000");
    }

    #[test]
    fn snapshot_ts_is_25min_aligned() {
        // 只验证格式与 25 分钟对齐性质
        let ts = snapshot_ts();
        assert_eq!(ts.len(), 12);
        let mm: u32 = ts[10..].parse().unwrap();
        assert!(mm % 25 == 0, "{ts}");
    }

    #[test]
    fn source_labels() {
        assert_eq!(source_label("ths"), "同花顺");
        assert_eq!(source_label("dfcf"), "东方财富");
        assert_eq!(source_label("tgb"), "淘股吧");
        assert_eq!(source_label("x"), "");
    }
}
