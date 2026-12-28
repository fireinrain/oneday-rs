//! 两市成交额抓取（对齐 `app/data/fetcher.py` 的 market-amount 段）。
//!
//! 源实现的官方交易所口径（上交所/深交所每日概况）经 akshare 获取，Rust 侧不可用
//! （见 NEEDS_CONFIRMATION Q-002）；保留腾讯收盘行情与东财指数日线两个降级源。
use serde_json::{json, Value};

use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

/// 腾讯当日收盘成交额（亿元）。字段 [37] 为万元，时间戳 [30] 做日期与 15:00 双重校验。
pub async fn tx_market_amount(state: &AppState, d: &str) -> (Option<f64>, Option<f64>) {
    let codes = vec!["sh000001".to_string(), "sz399106".to_string()];
    let raw = crate::modules::watch::quotes::tx_raw(&state.http, &codes).await;
    let mut out = (None, None);
    for (slot, code) in [("sh", "000001"), ("sz", "399106")] {
        let Some(f) = raw.get(code) else { continue };
        if f.len() <= 37 {
            continue;
        }
        let ts = &f[30];
        if ts.len() < 14 || &ts[..8] != d || &ts[8..] < "150000" {
            continue;
        }
        let Ok(v) = f[37].parse::<f64>() else {
            continue;
        };
        let v = v / 1e4;
        if v > 0.0 {
            if slot == "sh" {
                out.0 = Some(v);
            } else {
                out.1 = Some(v);
            }
        }
    }
    out
}

/// 东财 push2his 指数日线成交额（元 → 亿元）。
pub async fn em_index_amount(state: &AppState, d: &str, secid: &str) -> Option<f64> {
    let v: Value = state
        .http
        .get("https://push2his.eastmoney.com/api/qt/stock/kline/get")
        .query(&[
            ("secid", secid),
            ("fields1", "f1,f2,f3"),
            ("fields2", "f51,f52,f53,f54,f55,f56,f57"),
            ("klt", "101"),
            ("fqt", "0"),
            ("beg", d),
            ("end", d),
        ])
        .timeout(std::time::Duration::from_secs(state.config.fetch_timeout))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let line = v
        .get("data")?
        .get("klines")?
        .as_array()?
        .first()?
        .as_str()?
        .to_string();
    let f: Vec<&str> = line.split(',').collect();
    let v = f.get(6)?.parse::<f64>().ok()? / 1e8;
    if v > 0.0 {
        Some(v)
    } else {
        None
    }
}

/// 两市成交额（亿元）：腾讯收盘行情 → 东财 push2his 指数日线。
pub async fn fetch_market_amount(state: &AppState, d: &str) -> Value {
    let (mut sh, mut sz) = tx_market_amount(state, d).await;
    if sh.is_none() {
        sh = em_index_amount(state, d, "1.000001").await;
    }
    if sz.is_none() {
        sz = em_index_amount(state, d, "0.399001").await;
    }
    json!({"date": d, "sh_amount": sh, "sz_amount": sz})
}

/// 已有当日两市成交额则直接返回 cached；否则抓取并落库。
pub async fn ensure_market_amount(state: &AppState, d: &str) -> AppResult<Value> {
    let cached = store::get_market_amount(&state.db, d, d).await?;
    if let Some(row) = cached.get(d) {
        if !row.get("total_amount").map(Value::is_null).unwrap_or(true) {
            return Ok(json!({"date": d, "status": "cached"}));
        }
    }
    let mut res = fetch_market_amount(state, d).await;
    let sh = res.get("sh_amount").and_then(Value::as_f64);
    let sz = res.get("sz_amount").and_then(Value::as_f64);
    if sh.is_none() && sz.is_none() {
        // 两市均无数据（接口失败或非交易日）：不落库，交由上层重试
        if let Value::Object(ref mut m) = res {
            m.insert("status".into(), Value::from("failed"));
        }
        return Ok(res);
    }
    store::save_market_amount(&state.db, d, sh, sz).await?;
    if let Value::Object(ref mut m) = res {
        m.insert("status".into(), Value::from("ok"));
    }
    Ok(res)
}

/// 补抓最近 N 个交易日缺失的两市成交额（自愈、幂等，不覆盖已有值）。
pub async fn backfill_market_amount(state: &AppState, days: i64) -> AppResult<Value> {
    let all = store::trading_dates(&state.db).await?;
    let start = all.len().saturating_sub(days.max(0) as usize);
    let mut filled: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for d in &all[start..] {
        let cached = store::get_market_amount(&state.db, d, d).await?;
        if let Some(row) = cached.get(d.as_str()) {
            if !row.get("total_amount").map(Value::is_null).unwrap_or(true) {
                continue;
            }
        }
        let res = fetch_market_amount(state, d).await;
        let sh = res.get("sh_amount").and_then(Value::as_f64);
        let sz = res.get("sz_amount").and_then(Value::as_f64);
        if sh.is_none() && sz.is_none() {
            failed.push(d.clone());
            continue;
        }
        store::save_market_amount(&state.db, d, sh, sz).await?;
        filled.push(d.clone());
    }
    if !failed.is_empty() {
        tracing::warn!("成交额补抓失败：{}", failed.join(","));
    }
    Ok(json!({"filled": filled, "failed": failed}))
}

// ---------------------------------------------------------------- 涨跌停池（东财 push2ex）
use crate::db::{self, DbVal, RowMap};
use serde_json::Map;
use std::collections::HashMap;

const PUSH2EX: &str = "https://push2ex.eastmoney.com";
const UT: &str = "7eea3edcaed734bea9cbfc24409ed989";

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}
fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}
fn zfill6(v: Option<&Value>) -> String {
    let s = text(v);
    if s.chars().all(|c| c.is_ascii_digit()) && s.len() < 6 {
        format!("{:0>6}", s)
    } else {
        s
    }
}
fn scaled(v: Option<&Value>, div: f64) -> Value {
    num(v).map(|x| Value::from(x / div)).unwrap_or(Value::Null)
}
fn opt_value(v: Option<&Value>) -> Value {
    match v {
        Some(v) if !v.is_null() => v.clone(),
        _ => Value::Null,
    }
}

/// 抓取某日涨停/炸板/跌停池（东财 push2ex，字段与 akshare 列名对齐）。
pub async fn fetch_limit_up(state: &AppState, d: &str) -> (Vec<RowMap>, Vec<RowMap>, Vec<RowMap>) {
    let zu = fetch_pool(state, d, "ZT", "fbt:asc", "10000").await;
    let zb = fetch_pool(state, d, "ZB", "fbt:asc", "5000").await;
    let dt = fetch_pool(state, d, "DT", "fund:asc", "10000").await;

    let zu_rows: Vec<RowMap> = zu
        .iter()
        .map(|x| {
            let days = x
                .get("zttj")
                .and_then(|z| z.get("days"))
                .map(|v| text(Some(v)))
                .unwrap_or_default();
            let ct = x
                .get("zttj")
                .and_then(|z| z.get("ct"))
                .map(|v| text(Some(v)))
                .unwrap_or_default();
            Map::from_iter([
                ("date".to_string(), Value::from(d)),
                ("code".to_string(), Value::from(text(x.get("c")))),
                ("name".to_string(), Value::from(text(x.get("n")))),
                ("pct".to_string(), opt_value(x.get("zdp"))),
                ("price".to_string(), scaled(x.get("p"), 1000.0)),
                ("amount".to_string(), opt_value(x.get("amount"))),
                ("float_mv".to_string(), opt_value(x.get("ltsz"))),
                ("total_mv".to_string(), opt_value(x.get("tshare"))),
                ("turnover".to_string(), opt_value(x.get("hs"))),
                ("seal_amt".to_string(), opt_value(x.get("fund"))),
                ("first_seal".to_string(), Value::from(zfill6(x.get("fbt")))),
                ("last_seal".to_string(), Value::from(zfill6(x.get("lbt")))),
                ("break_count".to_string(), opt_value(x.get("zbc"))),
                ("up_count".to_string(), Value::from(format!("{days}/{ct}"))),
                ("consecutive".to_string(), opt_value(x.get("lbc"))),
                ("industry".to_string(), Value::from(text(x.get("hybk")))),
            ])
        })
        .collect();

    let zb_rows: Vec<RowMap> = zb
        .iter()
        .map(|x| {
            Map::from_iter([
                ("date".to_string(), Value::from(d)),
                ("code".to_string(), Value::from(text(x.get("c")))),
                ("name".to_string(), Value::from(text(x.get("n")))),
                ("pct".to_string(), opt_value(x.get("zdp"))),
                ("price".to_string(), scaled(x.get("p"), 1000.0)),
                ("limit_price".to_string(), scaled(x.get("ztp"), 1000.0)),
                ("amount".to_string(), opt_value(x.get("amount"))),
                ("float_mv".to_string(), opt_value(x.get("ltsz"))),
                ("total_mv".to_string(), opt_value(x.get("tshare"))),
                ("turnover".to_string(), opt_value(x.get("hs"))),
                ("first_seal".to_string(), Value::from(zfill6(x.get("fbt")))),
                ("break_count".to_string(), opt_value(x.get("zbc"))),
                ("amplitude".to_string(), opt_value(x.get("zf"))),
                ("industry".to_string(), Value::from(text(x.get("hybk")))),
            ])
        })
        .collect();

    let dt_rows: Vec<RowMap> = dt
        .iter()
        .map(|x| {
            Map::from_iter([
                ("date".to_string(), Value::from(d)),
                ("code".to_string(), Value::from(text(x.get("c")))),
                ("name".to_string(), Value::from(text(x.get("n")))),
                ("pct".to_string(), opt_value(x.get("zdp"))),
                ("price".to_string(), scaled(x.get("p"), 1000.0)),
                ("amount".to_string(), opt_value(x.get("amount"))),
                ("float_mv".to_string(), opt_value(x.get("ltsz"))),
                ("total_mv".to_string(), opt_value(x.get("tshare"))),
                ("turnover".to_string(), opt_value(x.get("hs"))),
                ("seal_amt".to_string(), opt_value(x.get("fund"))),
                ("seal_time".to_string(), Value::from(zfill6(x.get("lbt")))),
                ("break_count".to_string(), opt_value(x.get("zbc"))),
                ("industry".to_string(), Value::from(text(x.get("hybk")))),
            ])
        })
        .collect();
    let mut zu_rows = crate::codes::drop_bj_rows(zu_rows, &["code"]);
    let zb_rows = crate::codes::drop_bj_rows(zb_rows, &["code"]);
    let dt_rows = crate::codes::drop_bj_rows(dt_rows, &["code"]);
    // 涨停原因补充（CLS，仅当天；失败/非当天不影响主池，且不覆盖已有原因）
    if !zu_rows.is_empty() && d == crate::time::now_cn().format("%Y%m%d").to_string() {
        let reason_map = cls_up_reason_map(state).await;
        if !reason_map.is_empty() {
            let mut hit = 0usize;
            for row in zu_rows.iter_mut() {
                let code = text(row.get("code"));
                if let Some(reason) = reason_map.get(&code) {
                    if !reason.is_empty() {
                        row.insert("up_reason".to_string(), Value::from(reason.clone()));
                        hit += 1;
                    }
                }
            }
            if hit > 0 {
                tracing::info!("CLS涨停原因补充 {d}：命中 {hit}/{}", zu_rows.len());
            }
        }
    }
    (zu_rows, zb_rows, dt_rows)
}

/// 财联社当日涨停池涨停原因映射（code -> up_reason），失败返回空 map。
async fn cls_up_reason_map(state: &AppState) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let resp = state
        .http
        .get("https://x-quote.cls.cn/quote/index/up_down_analysis")
        .query(&[
            ("app", "CailianpressWeb"),
            ("os", "web"),
            ("rever", "1"),
            ("sv", "8.4.6"),
            ("type", "up_pool"),
            ("way", "last_px"),
            ("sign", "a6ab28604a6dbe891cdbd7764799eda1"),
        ])
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36",
        )
        .header("Referer", "https://www.cls.cn/")
        .timeout(std::time::Duration::from_secs(state.config.fetch_timeout))
        .send()
        .await;
    let resp = match resp {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            tracing::warn!("CLS涨停原因抓取失败，已降级：HTTP {}", r.status());
            return out;
        }
        Err(e) => {
            tracing::warn!(
                "CLS涨停原因抓取失败，已降级：{}",
                e.to_string().chars().take(120).collect::<String>()
            );
            return out;
        }
    };
    let data: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                "CLS涨停原因抓取失败，已降级：{}",
                e.to_string().chars().take(120).collect::<String>()
            );
            return out;
        }
    };
    parse_cls_up_reason_map(&data, &mut out)
}

fn parse_cls_up_reason_map(
    data: &Value,
    out: &mut HashMap<String, String>,
) -> HashMap<String, String> {
    let code_ok = data.get("code").and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    });
    if code_ok != Some(200) {
        tracing::warn!(
            "CLS涨停原因接口返回异常 code={:?} msg={}",
            data.get("code"),
            data.get("msg")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .take(80)
                .collect::<String>()
        );
        return std::mem::take(out);
    }
    let items = data
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for item in items {
        let secu = item
            .get("secu_code")
            .map(|v| text(Some(v)).trim().to_string())
            .unwrap_or_default();
        let reason = item
            .get("up_reason")
            .map(|v| text(Some(v)).trim().to_string())
            .unwrap_or_default();
        if secu.is_empty() || reason.is_empty() {
            continue;
        }
        let chars: Vec<char> = secu.chars().collect();
        let code: String = if chars.len() >= 6 {
            chars[chars.len() - 6..].iter().collect()
        } else {
            secu
        };
        if code.chars().all(|c| c.is_ascii_digit()) {
            out.insert(code, reason);
        }
    }
    out.clone()
}

async fn fetch_pool(
    state: &AppState,
    d: &str,
    kind: &str,
    sort: &str,
    pagesize: &str,
) -> Vec<Value> {
    let url = format!("{PUSH2EX}/getTopic{kind}Pool");
    let params = [
        ("ut", UT),
        ("dpt", "wz.ztzt"),
        ("Pageindex", "0"),
        ("pagesize", pagesize),
        ("sort", sort),
        ("date", d),
    ];
    let tries = state.config.fetch_retry.max(1);
    for attempt in 0..tries {
        let res = state
            .http
            .get(&url)
            .query(&params)
            .timeout(std::time::Duration::from_secs(state.config.fetch_timeout))
            .send()
            .await;
        if let Ok(resp) = res {
            if let Ok(v) = resp.json::<Value>().await {
                if v.get("data").map(Value::is_null).unwrap_or(true) {
                    return Vec::new();
                }
                return v
                    .get("data")
                    .and_then(|x| x.get("pool"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
        }
        if attempt + 1 < tries {
            tokio::time::sleep(std::time::Duration::from_millis(600 * (attempt as u64 + 1))).await;
        }
    }
    Vec::new()
}

fn days_between(d: &str) -> Option<i64> {
    let date = chrono::NaiveDate::parse_from_str(d, "%Y%m%d").ok()?;
    Some((crate::time::now_cn().date_naive() - date).num_days())
}

/// 东财池接口约保留最近 30 个交易日（≈42 自然日）；60 日之外直接走 thsdk。
fn is_old_date(d: &str) -> bool {
    days_between(d).map(|x| x > 60).unwrap_or(false)
}
fn maybe_stale(d: &str) -> bool {
    days_between(d).map(|x| x > 35).unwrap_or(false)
}

/// 历史涨跌停池兜底：原 `_try_thsdk`，Rust 通过同花顺 Fuyao 公开 API 实现
/// （未配置 `HITHINK_FINANCE_API_KEY` 时 `ensure_history` 返回 `unavailable`）。
async fn try_ths_history(state: &AppState, d: &str) -> AppResult<Value> {
    let st = crate::thsdsource::ensure_history(state, d).await;
    if st == "cached" || st == "unavailable" {
        return Ok(json!({"date": d, "status": st, "source": "thsdk"}));
    }
    let trading = crate::store::is_trading_day(&state.db, d)
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
    Ok(json!({"date": d, "status": "no_data", "trading_day": trading}))
}

/// 抓取某日涨跌停池入库；非交易日/盘中/历史超期等边界与源一致。
pub async fn ensure_pool_date(state: &AppState, date_: &str) -> AppResult<Value> {
    let d = date_.to_string();
    let today = crate::time::today_ymd();
    if d > today {
        return Ok(json!({"date": d, "status": "future_date", "trading_day": false}));
    }
    if crate::store::is_trading_day(&state.db, &d).await? == Some(false) {
        return Ok(json!({"date": d, "status": "not_trading_day", "trading_day": false}));
    }
    if d == today {
        use chrono::Timelike;
        let now = crate::time::now_cn();
        if (now.hour(), now.minute()) < (15, 0) {
            return Ok(json!({"date": d, "status": "intraday", "trading_day": Value::Null}));
        }
    }
    if crate::store::pool_exists(&state.db, "limit_up", &d).await? {
        if !is_old_date(&d) {
            let _ = ensure_market_amount(state, &d).await;
        }
        return Ok(json!({"date": d, "status": "cached"}));
    }
    if is_old_date(&d) {
        return try_ths_history(state, &d).await;
    }
    let (zu, zb, dt) = fetch_limit_up(state, &d).await;
    if zu.is_empty() && zb.is_empty() && dt.is_empty() {
        if maybe_stale(&d) {
            return try_ths_history(state, &d).await;
        }
        return Ok(json!({"date": d, "status": "no_data", "trading_day": false}));
    }
    crate::store::save_pool(&state.db, "limit_up_pool", &zu, &["date", "code"]).await?;
    crate::store::save_pool(&state.db, "break_pool", &zb, &["date", "code"]).await?;
    crate::store::save_pool(&state.db, "limit_down_pool", &dt, &["date", "code"]).await?;
    db::set_fetch_meta(&state.db, &d, "pool").await?;
    let _ = ensure_market_amount(state, &d).await;
    Ok(json!({
        "date": d, "limit_up": zu.len(), "break": zb.len(),
        "limit_down": dt.len(), "trading_day": true,
    }))
}

/// 补抓最近 N 个交易日缺失的涨停池（自愈、幂等；今天由日更负责）。
pub async fn catch_up_recent_pools(state: &AppState, days: i64) -> AppResult<Value> {
    let today = crate::time::today_ymd();
    let dates: Vec<String> = crate::store::recent_trading_days(&state.db, &today, days + 1)
        .await?
        .into_iter()
        .filter(|d| d.as_str() < today.as_str())
        .collect();
    let mut missing: Vec<String> = Vec::new();
    for d in dates {
        if !crate::store::pool_exists(&state.db, "limit_up", &d).await? {
            missing.push(d);
        }
    }
    if missing.is_empty() {
        return Ok(json!({"filled": [], "failed": []}));
    }
    let mut filled: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for d in missing {
        match ensure_pool_date(state, &d).await {
            Ok(r) if r.get("trading_day").and_then(Value::as_bool) == Some(true) => filled.push(d),
            _ => failed.push(d),
        }
    }
    if !filled.is_empty() {
        tracing::info!("涨停池补抓 {} 天：{}", filled.len(), filled.join(","));
    }
    if !failed.is_empty() {
        tracing::warn!("涨停池补抓失败：{}", failed.join(","));
    }
    Ok(json!({"filled": filled, "failed": failed}))
}

/// 供测试：池内字段换算。
pub fn pool_price(p: Option<&Value>) -> Value {
    scaled(p, 1000.0)
}

#[allow(dead_code)]
fn _unused(_: HashMap<String, i64>, _: DbVal) {}

// ---------------------------------------------------------------- 全市场收盘快照
/// 腾讯全市场实时报价 → 收盘快照（仅保留涨跌幅 >= 4.5% 的强势样本）。
pub async fn fetch_all_market_spot(state: &AppState) -> Vec<RowMap> {
    let univ = crate::store::get_stock_list(&state.db)
        .await
        .unwrap_or_default();
    if univ.is_empty() {
        return Vec::new();
    }
    let symbols: Vec<String> = univ
        .iter()
        .map(|u| {
            format!(
                "{}{}",
                u.get("market").and_then(Value::as_str).unwrap_or(""),
                u.get("code").and_then(Value::as_str).unwrap_or("")
            )
        })
        .collect();
    let mut out: Vec<RowMap> = Vec::new();
    let mut dead: Vec<String> = Vec::new();
    for (i, batch) in symbols.chunks(400).enumerate() {
        let url = format!("https://qt.gtimg.cn/q={}", batch.join(","));
        let text = match state
            .http
            .get(&url)
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await
        {
            Ok(r) => match r.text().await {
                Ok(t) => t,
                Err(e) => {
                    dead.push(format!(
                        "[{}:{}]({})",
                        i * 400,
                        i * 400 + batch.len(),
                        &e.to_string()[..e.to_string().len().min(60)]
                    ));
                    continue;
                }
            },
            Err(e) => {
                dead.push(format!(
                    "[{}:{}]({})",
                    i * 400,
                    i * 400 + batch.len(),
                    &e.to_string()[..e.to_string().len().min(60)]
                ));
                continue;
            }
        };
        for line in text.split(';') {
            let Some((_, rest)) = line.split_once("=\"") else {
                continue;
            };
            let f: Vec<&str> = rest.trim_end_matches(['"', ';']).split('~').collect();
            if f.len() < 46 {
                continue;
            }
            let code = f.get(2).copied().unwrap_or("");
            if crate::codes::is_bj_code(code) {
                continue;
            }
            let Ok(pct) = f.get(32).copied().unwrap_or("").parse::<f64>() else {
                continue;
            };
            if pct < 4.5 {
                continue;
            }
            let fl = |idx: usize, mult: f64| -> Option<f64> {
                f.get(idx)?.parse::<f64>().ok().map(|x| x * mult)
            };
            let amt_wan = fl(37, 1.0);
            let opt = |v: Option<f64>| v.map(Value::from).unwrap_or(Value::Null);
            out.push(Map::from_iter([
                ("code".to_string(), Value::from(code)),
                (
                    "name".to_string(),
                    Value::from(f.get(1).copied().unwrap_or("")),
                ),
                ("price".to_string(), opt(fl(3, 1.0))),
                ("pct".to_string(), Value::from(pct)),
                ("volume".to_string(), opt(fl(6, 1.0))),
                ("amount".to_string(), opt(amt_wan.map(|x| x * 1e4))),
                ("turnover".to_string(), opt(fl(38, 1.0))),
                ("amplitude".to_string(), opt(fl(43, 1.0))),
                (
                    "float_mv".to_string(),
                    opt(fl(44, 1e8).filter(|x| *x != 0.0)),
                ),
                (
                    "total_mv".to_string(),
                    opt(fl(45, 1e8).filter(|x| *x != 0.0)),
                ),
            ]));
        }
    }
    if !dead.is_empty() {
        tracing::warn!(
            "fetch_all_market_spot 有 {}/{} 批整批失败：{}",
            dead.len(),
            symbols.len().div_ceil(400),
            dead.join("; ")
        );
    }
    out
}

/// 抓取当日全市场快照入库（仅强势样本）。
pub async fn ensure_snapshot(state: &AppState, d: &str) -> AppResult<Value> {
    if crate::store::snapshot_exists(&state.db, d).await? {
        return Ok(json!({"date": d, "status": "cached", "count": 0}));
    }
    let rows = fetch_all_market_spot(state).await;
    if rows.is_empty() {
        return Ok(json!({"date": d, "status": "empty", "count": 0}));
    }
    let n = crate::store::save_snapshot(&state.db, d, &rows).await?;
    db::set_fetch_meta(&state.db, d, "snapshot").await?;
    Ok(json!({"date": d, "status": "ok", "count": n}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cls_up_reason_parser_normalizes_codes_and_ignores_bad_rows() {
        let v = json!({
            "code": 200,
            "data": [
                {"secu_code": "sh600000", "up_reason": " 银行 "},
                {"secu_code": "830799", "up_reason": "北交所"},
                {"secu_code": "000001", "up_reason": ""},
                {"secu_code": "abc123", "up_reason": "非法"}
            ]
        });
        let mut m = HashMap::new();
        let got = parse_cls_up_reason_map(&v, &mut m);
        assert_eq!(got.get("600000").map(String::as_str), Some("银行"));
        assert_eq!(got.get("830799").map(String::as_str), Some("北交所"));
        assert_eq!(got.len(), 2);
        let bad = json!({"code": 500, "msg": "err"});
        assert!(parse_cls_up_reason_map(&bad, &mut HashMap::new()).is_empty());
    }

    #[test]
    fn tencent_timestamp_gate_rejects_other_days() {
        // 纯逻辑：日期不一致或不足 15:00 的时间戳必须被剔除（不发网络请求）。
        let gate = |ts: &str, d: &str| ts.len() >= 14 && &ts[..8] == d && &ts[8..] >= "150000";
        assert!(gate("20261223150001", "20261223"));
        assert!(!gate("20261223145959", "20261223"));
        assert!(!gate("20261222150000", "20261223"));
        assert!(!gate("bad", "20261223"));
    }
}
