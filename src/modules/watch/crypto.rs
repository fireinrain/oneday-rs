//! 加密观察：CoinLore 市值榜 + Gate.io 实时价格（市值前 60 + 全市场概览，15s 缓存）。
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::error::AppResult;
use crate::security::AuthUser;
use crate::state::AppState;

use super::cached_ok;

const TOP_N: usize = 60;
const BASE: &str = "https://api.coinlore.net/api";
const GATE_TICKERS: &str = "https://api.gateio.ws/api/v4/spot/tickers";
const GATE_TIMEOUT_SECS: u64 = 10;
const GATE_ALIASES: [(&str, &str); 3] = [("WETH", "ETH"), ("WBNB", "BNB"), ("MATIC", "POL")];
const LAST_GOOD_KEY: &str = "crypto:last_good";
const LAST_GOOD_TTL: u64 = 7 * 24 * 3600;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/crypto/snapshot", get(snapshot))
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            if s.is_empty() || s == "-" {
                None
            } else {
                s.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

fn num_int(v: Option<&Value>) -> Option<i64> {
    num(v).map(|x| x as i64)
}

fn round_to(x: f64, digits: i32) -> f64 {
    // Rust 浮点空求和会得到 -0.0，Python 是 0；归一化避免 JSON 出现 "-0.0"
    let v = crate::modules::common::py_round(x, digits);
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

fn stamp() -> String {
    crate::time::now_str()
}

async fn http_get(state: &AppState, path: &str, params: &[(&str, String)]) -> Option<Value> {
    let resp = state
        .http
        .get(format!("{BASE}{path}"))
        .query(params)
        .send()
        .await;
    match resp {
        Ok(r) => match r.error_for_status() {
            Ok(r) => r.json::<Value>().await.ok(),
            Err(e) => {
                tracing::warn!("CoinLore {path} 抓取失败：{e}");
                None
            }
        },
        Err(e) => {
            tracing::warn!("CoinLore {path} 抓取失败：{e}");
            None
        }
    }
}

/// Gate.io 全部 USDT 现货币对，返回 `{基础币代码: 行情行}`。
async fn gate_quotes(state: &AppState) -> Map<String, Value> {
    let mut out = Map::new();
    let resp = state
        .http
        .get(GATE_TICKERS)
        .timeout(std::time::Duration::from_secs(GATE_TIMEOUT_SECS))
        .send()
        .await;
    let rows: Vec<Value> = match resp {
        Ok(r) => match r.error_for_status() {
            Ok(r) => match r.json::<Value>().await {
                Ok(Value::Array(a)) => a,
                _ => return out,
            },
            Err(e) => {
                tracing::warn!("Gate.io 行情抓取失败，回退 CoinLore 原值：{e}");
                return out;
            }
        },
        Err(e) => {
            tracing::warn!("Gate.io 行情抓取失败，回退 CoinLore 原值：{e}");
            return out;
        }
    };
    for row in rows {
        let Some(pair) = row.get("currency_pair").and_then(Value::as_str) else {
            continue;
        };
        let Some(base) = pair.strip_suffix("_USDT") else {
            continue;
        };
        match num(row.get("last")) {
            Some(last) if last > 0.0 => {
                out.insert(base.to_uppercase(), row);
            }
            _ => continue,
        }
    }
    out
}

fn coin(row: &Value, stamped: &str, gate: Option<&Value>) -> Value {
    let mut price = num(row.get("price_usd"));
    let mut pct = num(row.get("percent_change_24h"));
    let mut amount = num(row.get("volume24"));
    let supply = num(row.get("csupply"));
    let mut market_cap = num(row.get("market_cap_usd"));

    if let Some(g) = gate {
        if let Some(live) = num(g.get("last")).filter(|p| *p > 0.0) {
            price = Some(live);
            if let Some(s) = supply.filter(|s| *s > 0.0) {
                market_cap = Some(live * s);
            }
        }
        if let Some(live_pct) = num(g.get("change_percentage")) {
            pct = Some(live_pct);
        }
        if amount.is_none() {
            amount = num(g.get("quote_volume"));
        }
    }

    // 源只给 24h 涨跌幅，涨跌额反推：prev = price / (1 + pct/100)
    let change = match (price, pct) {
        (Some(p), Some(pc)) if pc > -100.0 => Some(round_to(p - p / (1.0 + pc / 100.0), 8)),
        _ => None,
    };
    let opt = |v: Option<f64>| v.map(Value::from).unwrap_or(Value::Null);
    json!({
        "code": row.get("symbol").and_then(Value::as_str).unwrap_or(""),
        "name": row.get("name").and_then(Value::as_str)
            .or_else(|| row.get("symbol").and_then(Value::as_str)).unwrap_or(""),
        "rank": num_int(row.get("rank")).map(Value::from).unwrap_or(Value::Null),
        "price": opt(price),
        "change": opt(change),
        "pct": opt(pct),
        "pct_1h": opt(num(row.get("percent_change_1h"))),
        "pct_7d": opt(num(row.get("percent_change_7d"))),
        "amount": opt(amount),
        "market_cap": opt(market_cap),
        "updated_at": stamped,
    })
}

fn global(raw: Option<&Value>, stamped: &str) -> Value {
    let Some(Value::Array(list)) = raw else {
        return Value::Null;
    };
    let Some(g) = list.first() else {
        return Value::Null;
    };
    if !g.is_object() {
        return Value::Null;
    }
    let opt = |v: Option<f64>| v.map(Value::from).unwrap_or(Value::Null);
    json!({
        "total_mcap": opt(num(g.get("total_mcap"))),
        "total_volume": opt(num(g.get("total_volume"))),
        "btc_d": opt(num(g.get("btc_d"))),
        "eth_d": opt(num(g.get("eth_d"))),
        "mcap_change": opt(num(g.get("mcap_change"))),
        "volume_change": opt(num(g.get("volume_change"))),
        "coins_count": num_int(g.get("coins_count")).map(Value::from).unwrap_or(Value::Null),
        "updated_at": stamped,
    })
}

fn empty(message: &str) -> Value {
    json!({
        "coins": [], "global": null, "pool_size": TOP_N,
        "breadth": {"up": 0, "down": 0, "flat": 0, "avg_pct": null},
        "source": "coinlore", "updated_at": null, "error": message, "stale": false,
    })
}

async fn snapshot(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    cached_ok(&state, "api:crypto", "snapshot", json!({}), 15, || async {
        Ok(build_snapshot(&state).await)
    })
    .await
}

pub async fn build_snapshot(state: &AppState) -> Value {
    let stamped = stamp();
    let tickers = http_get(
        state,
        "/tickers",
        &[("start", "0".to_string()), ("limit", TOP_N.to_string())],
    )
    .await;
    let rows: Vec<Value> = tickers
        .as_ref()
        .and_then(|t| t.get("data"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let gate = gate_quotes(state).await;
    let mut coins: Vec<Value> = Vec::new();
    for r in &rows {
        if !r.is_object() {
            continue;
        }
        let sym = r
            .get("symbol")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_uppercase();
        let g = gate.get(&sym).or_else(|| {
            GATE_ALIASES
                .iter()
                .find(|(from, _)| *from == sym)
                .and_then(|(_, to)| gate.get(*to))
        });
        coins.push(coin(r, &stamped, g));
    }
    coins.sort_by(|a, b| {
        let mc = |x: &Value| x["market_cap"].as_f64().unwrap_or(0.0);
        mc(b)
            .partial_cmp(&mc(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let glob = global(http_get(state, "/global", &[]).await.as_ref(), &stamped);

    let pcts: Vec<f64> = coins.iter().filter_map(|c| c["pct"].as_f64()).collect();
    let avg = if pcts.is_empty() {
        Value::Null
    } else {
        Value::from(round_to(pcts.iter().sum::<f64>() / pcts.len() as f64, 2))
    };
    let result = json!({
        "coins": coins,
        "global": glob,
        "pool_size": TOP_N,
        "breadth": {
            "up": pcts.iter().filter(|p| **p > 0.0).count(),
            "down": pcts.iter().filter(|p| **p < 0.0).count(),
            "flat": pcts.iter().filter(|p| **p == 0.0).count(),
            "avg_pct": avg,
        },
        "source": if gate.is_empty() { "coinlore" } else { "coinlore+gate" },
        "updated_at": stamped,
        "error": if gate.is_empty() { Value::from("实时行情源 Gate.io 暂不可用，价格回退 CoinLore（可能滞后）") } else { Value::Null },
        "stale": false,
    });

    if !result["coins"]
        .as_array()
        .map(|a| a.is_empty())
        .unwrap_or(true)
    {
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
                    "行情源暂无数据，显示上次成功快照（{at}，北京时间）"
                )),
            );
            return Value::Object(last);
        }
    }
    empty("行情源暂无数据，且无历史快照可回退")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_accept_strings_and_placeholders() {
        assert_eq!(num(Some(&json!("1.5"))), Some(1.5));
        assert_eq!(num(Some(&json!(2))), Some(2.0));
        assert_eq!(num(Some(&json!("-"))), None);
        assert_eq!(num(Some(&json!(""))), None);
        assert_eq!(num(Some(&json!(null))), None);
        assert_eq!(num(None), None);
    }

    #[test]
    fn change_is_back_derived_from_pct() {
        let row = json!({"symbol": "BTC", "name": "Bitcoin", "price_usd": "100", "percent_change_24h": "25"});
        let c = coin(&row, "2026-12-24 01:00:00", None);
        assert_eq!(c["price"], 100.0);
        assert_eq!(c["pct"], 25.0);
        assert_eq!(c["change"], 20.0); // 100 - 100/1.25
    }

    #[test]
    fn gate_overrides_price_and_recomputes_cap() {
        let row =
            json!({"symbol": "ETH", "price_usd": "10", "csupply": "100", "market_cap_usd": "1000"});
        let gate = json!({"last": "12", "change_percentage": "-5"});
        let c = coin(&row, "t", Some(&gate));
        assert_eq!(c["price"], 12.0);
        assert_eq!(c["pct"], -5.0);
        assert_eq!(c["market_cap"], 1200.0);
    }

    #[test]
    fn global_takes_first_element() {
        let raw = json!([{"total_mcap": "1000", "coins_count": "5"}]);
        let g = global(Some(&raw), "t");
        assert_eq!(g["total_mcap"], 1000.0);
        assert_eq!(g["coins_count"], 5);
        assert!(global(Some(&json!([])), "t").is_null());
        assert!(global(None, "t").is_null());
    }
}
