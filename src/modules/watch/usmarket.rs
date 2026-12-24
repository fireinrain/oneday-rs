//! 美股观察：腾讯 qt.gtimg 免费实时行情（4 大指数 + 312 只代表股，15s 缓存）。
use std::collections::HashMap;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::error::AppResult;
use crate::security::AuthUser;
use crate::state::AppState;

use super::cached_ok;
use super::us_tickers::TICKERS;

pub const INDICES: [(&str, &str); 4] = [
    ("DJI", "道琼斯"),
    ("IXIC", "纳斯达克"),
    ("INX", "标普500"),
    ("NDX", "纳指100"),
];

const BATCH: usize = 100; // 单请求 100 只
const LAST_GOOD_KEY: &str = "usmarket:last_good";
const LAST_GOOD_TTL: u64 = 7 * 24 * 3600;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/us-market/snapshot", get(snapshot))
}

fn num(f: &[String], i: usize) -> Option<f64> {
    let v = f.get(i)?;
    if v.is_empty() || v == "-" {
        return None;
    }
    v.parse::<f64>().ok()
}

fn opt(v: Option<f64>) -> Value {
    v.map(Value::from).unwrap_or(Value::Null)
}

fn quote(f: Option<&Vec<String>>, code: &str, name: &str) -> Value {
    let Some(f) = f else {
        return json!({
            "code": code, "name": if name.is_empty() { code } else { name },
            "price": null, "change": null, "pct": null, "high": null, "low": null,
            "amount": null, "market_cap": null, "updated_at": null
        });
    };
    let cap = num(f, 45);
    let src_name = f
        .get(1)
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| code.to_string());
    let updated = f.get(30).cloned().filter(|s| !s.is_empty());
    json!({
        "code": code,
        "name": if name.is_empty() { src_name } else { name.to_string() },
        "price": opt(num(f, 3)),
        "change": opt(num(f, 31)),
        "pct": opt(num(f, 32)),
        "high": opt(num(f, 33)),
        "low": opt(num(f, 34)),
        "amount": opt(num(f, 37)),
        "market_cap": opt(cap.map(|c| c * 1e8)),
        "updated_at": updated,
    })
}

fn empty(message: &str) -> Value {
    json!({
        "indices": INDICES.iter().map(|(c, n)| quote(None, c, n)).collect::<Vec<_>>(),
        "stocks": [], "hot": [], "pool_size": TICKERS.len(),
        "breadth": {"up": 0, "down": 0, "flat": 0, "avg_pct": null},
        "source": "tencent", "updated_at": null, "error": message, "stale": false,
    })
}

/// 一批腾讯报价：`{纯 ticker: fields}`（单批失败只丢这一批）。
async fn fetch(http: &reqwest::Client, codes: &[&str]) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    if codes.is_empty() {
        return out;
    }
    let url = format!(
        "https://qt.gtimg.cn/q={}",
        codes
            .iter()
            .map(|c| format!("us{c}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let text = match http
        .get(&url)
        .header("Referer", "https://gu.qq.com/")
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
    {
        Ok(r) => match r.text().await {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("美股批量行情读取失败（{} 只）：{e}", codes.len());
                return out;
            }
        },
        Err(e) => {
            tracing::warn!("美股批量行情获取失败（{} 只）：{e}", codes.len());
            return out;
        }
    };
    for line in text.split(';') {
        let Some((key, rest)) = line.split_once("=\"") else {
            continue;
        };
        let sym = key.trim();
        if !sym.starts_with("v_us") {
            continue;
        }
        let f: Vec<String> = rest
            .trim_end_matches(['"', ';', '\r', '\n'])
            .split('~')
            .map(str::to_string)
            .collect();
        out.insert(sym[4..].to_string(), f);
    }
    out
}

async fn snapshot(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    cached_ok(
        &state,
        "api:usmarket",
        "snapshot",
        json!({}),
        15,
        || async { Ok(build_snapshot(&state).await) },
    )
    .await
}

pub async fn build_snapshot(state: &AppState) -> Value {
    let idx_codes: Vec<&str> = INDICES.iter().map(|(c, _)| *c).collect();
    let idx_raw = fetch(&state.http, &idx_codes).await;
    let indices: Vec<Value> = INDICES
        .iter()
        .map(|(c, n)| quote(idx_raw.get(*c), c, n))
        .collect();

    let mut raw: HashMap<String, Vec<String>> = HashMap::new();
    for chunk in TICKERS.chunks(BATCH) {
        raw.extend(fetch(&state.http, chunk).await);
    }

    let mut stocks: Vec<Value> = Vec::new();
    for t in TICKERS {
        let q = quote(raw.get(*t), t, "");
        if !q["price"].is_null() {
            stocks.push(q);
        }
    }
    stocks.sort_by(|a, b| {
        let amt = |x: &Value| x["amount"].as_f64().unwrap_or(0.0);
        amt(b)
            .partial_cmp(&amt(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let pcts: Vec<f64> = stocks.iter().filter_map(|s| s["pct"].as_f64()).collect();
    let breadth = json!({
        "up": pcts.iter().filter(|p| **p > 0.0).count(),
        "down": pcts.iter().filter(|p| **p < 0.0).count(),
        "flat": pcts.iter().filter(|p| **p == 0.0).count(),
        "avg_pct": if pcts.is_empty() { Value::Null } else {
            let avg = pcts.iter().sum::<f64>() / pcts.len() as f64;
            Value::from(crate::modules::common::py_round(avg, 2))
        },
    });
    let mut stamps: Vec<String> = indices
        .iter()
        .chain(stocks.iter())
        .filter_map(|q| q["updated_at"].as_str().map(str::to_string))
        .collect();
    stamps.sort();
    let updated_at = stamps.pop();
    let result = json!({
        "indices": indices,
        "stocks": stocks,
        "hot": stocks.iter().take(8).cloned().collect::<Vec<_>>(),
        "pool_size": TICKERS.len(),
        "breadth": breadth,
        "source": "tencent",
        "updated_at": updated_at,
        "error": null,
        "stale": false,
    });

    if !stocks.is_empty() {
        state
            .cache
            .set_string(LAST_GOOD_KEY, &result.to_string(), LAST_GOOD_TTL)
            .await;
        return result;
    }
    if let Some(raw) = state.cache.get_string(LAST_GOOD_KEY).await {
        if let Ok(Value::Object(mut last)) = serde_json::from_str::<Value>(&raw) {
            last.insert("stale".into(), Value::Bool(true));
            let at = last
                .get("updated_at")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| "时间未知".into());
            last.insert(
                "error".into(),
                Value::from(format!(
                    "行情源暂无数据，显示上次成功快照（{at}，美东时间）"
                )),
            );
            return Value::Object(last);
        }
    }
    empty("行情源暂无数据，且无历史快照可回退")
}

/// 供测试：字段解析容错。
pub fn parse_field(fields: &[String], idx: usize) -> Option<f64> {
    num(fields, idx)
}

#[allow(dead_code)]
fn map_of(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_without_fields_is_null_shaped() {
        let q = quote(None, "AAPL", "苹果");
        assert_eq!(q["code"], "AAPL");
        assert_eq!(q["name"], "苹果");
        assert!(q["price"].is_null());
        assert!(q["updated_at"].is_null());
    }

    #[test]
    fn quote_parses_tencent_fields() {
        let mut f: Vec<String> = (0..50).map(|_| String::new()).collect();
        f[1] = "Apple".into();
        f[3] = "200.5".into();
        f[30] = "2026-12-23 16:00:00".into();
        f[32] = "1.25".into();
        f[37] = "1000".into();
        f[45] = "2.5".into();
        let q = quote(Some(&f), "AAPL", "");
        assert_eq!(q["name"], "Apple");
        assert_eq!(q["price"], 200.5);
        assert_eq!(q["pct"], 1.25);
        assert_eq!(q["market_cap"], 2.5e8);
        assert_eq!(q["updated_at"], "2026-12-23 16:00:00");
    }

    #[test]
    fn placeholder_fields_are_none() {
        let f: Vec<String> = ["", "-", "abc", "1.5"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(parse_field(&f, 0), None);
        assert_eq!(parse_field(&f, 1), None);
        assert_eq!(parse_field(&f, 2), None);
        assert_eq!(parse_field(&f, 3), Some(1.5));
        assert_eq!(parse_field(&f, 9), None);
    }

    #[test]
    fn ticker_pool_is_312_unique() {
        let set: std::collections::HashSet<&str> = TICKERS.iter().copied().collect();
        assert_eq!(TICKERS.len(), 312);
        assert_eq!(set.len(), 312);
    }
}
