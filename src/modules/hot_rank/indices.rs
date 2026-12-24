//! 指数实时分时 / 日K（腾讯 web.ifzq.gtimg.cn），对齐 `app/routers/indices.py`。
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::extract::ApiQuery;
use crate::modules::common::cached_ok;
use crate::modules::watch::market_status;
use crate::state::AppState;

/// 每日复盘页展示的指数：两市 + 创业板 + 科创板(科创50)。
pub const INDEXES: [(&str, &str, &str, &str); 4] = [
    ("000001", "sh000001", "1", "上证指数"),
    ("399001", "sz399001", "0", "深证成指"),
    ("399006", "sz399006", "0", "创业板指"),
    ("000688", "sh000688", "1", "科创50"),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/indices/minute", get(minute))
        .route("/api/indices/kline", get(kline))
}

#[derive(Debug, Deserialize)]
struct KlineQuery {
    #[serde(default = "code_default")]
    code: String,
    #[serde(default)]
    days: Option<String>,
}
fn code_default() -> String {
    "000001".into()
}

fn fl(v: Option<&str>) -> Option<f64> {
    match v? {
        "" | "-" => None,
        s => s.parse::<f64>().ok(),
    }
}

async fn get_json(
    state: &AppState,
    url: &str,
    params: &[(&str, String)],
    tries: usize,
) -> Result<Value, String> {
    let mut last = String::new();
    for attempt in 0..tries.max(1) {
        let res = async {
            let r = state
                .http
                .get(url)
                .query(params)
                .timeout(std::time::Duration::from_secs(state.config.fetch_timeout))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            // 对齐 requests.raise_for_status() 的错误文本：
            // `{status} {Client|Server} Error: {reason} for url: {full_url}`
            if !r.status().is_success() {
                return Err(requests_http_error(r.status(), r.url().as_str()));
            }
            r.json::<Value>().await.map_err(|e| e.to_string())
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
    Err(format!("指数行情抓取失败 {url}: {last}"))
}

fn round2(x: f64) -> f64 {
    let v = crate::modules::common::py_round(x, 2);
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

/// 对齐 `requests.Response.raise_for_status()` 的错误文本：
/// `{status} {Client|Server} Error: {reason} for url: {url}`。
pub fn requests_http_error(status: axum::http::StatusCode, url: &str) -> String {
    let kind = if status.is_client_error() {
        "Client Error"
    } else {
        "Server Error"
    };
    format!(
        "{} {}: {} for url: {}",
        status.as_u16(),
        kind,
        status.canonical_reason().unwrap_or(""),
        url
    )
}

async fn minute(State(state): State<AppState>) -> AppResult<Json<Value>> {
    cached_ok(&state, "api:indices", "minute", json!({}), 5, || async {
        let mut out: Vec<Value> = Vec::new();
        let mut err = String::new();
        for (code, symbol, market, name) in INDEXES {
            let res = async {
                let data = get_json(
                    &state,
                    "https://web.ifzq.gtimg.cn/appstock/app/minute/query",
                    &[("code", symbol.to_string())],
                    2,
                )
                .await?;
                let node = data
                    .get("data")
                    .and_then(|d| d.get(symbol))
                    .cloned()
                    .unwrap_or(Value::Null);
                let qt = node
                    .get("qt")
                    .and_then(|q| q.get(symbol))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let field = |i: usize| qt.get(i).and_then(Value::as_str);
                let prev = fl(field(4));
                let price = fl(field(3));
                let mut series: Vec<Value> = Vec::new();
                for line in node
                    .get("data")
                    .and_then(|d| d.get("data"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    let Some(text) = line.as_str() else { continue };
                    let parts: Vec<&str> = text.split_whitespace().collect();
                    if parts.len() < 2 {
                        continue;
                    }
                    let t = parts[0];
                    let p = fl(Some(parts[1]));
                    let pct = match (prev, p) {
                        (Some(prev), Some(p)) if prev != 0.0 => {
                            Some(round2((p - prev) / prev * 100.0))
                        }
                        _ => None,
                    };
                    let tt = if t.len() >= 4 {
                        format!("{}:{}", &t[..2], &t[2..4])
                    } else {
                        t.to_string()
                    };
                    series.push(json!({"t": tt, "p": p, "pct": pct}));
                }
                let pct = match (prev, price) {
                    (Some(prev), Some(p)) if prev != 0.0 => Some(round2((p - prev) / prev * 100.0)),
                    _ => None,
                };
                Ok::<Value, String>(json!({
                    "code": code, "name": name, "market": market,
                    "price": price, "prev_close": prev, "pct": pct, "rows": series,
                }))
            }
            .await;
            match res {
                Ok(v) => out.push(v),
                Err(e) => err = e.chars().take(120).collect(),
            }
        }
        if out.is_empty() {
            return Err(AppError::bad_gateway(format!(
                "腾讯指数行情暂不可用：{err}"
            )));
        }
        Ok(json!({
            "date": crate::time::now_cn().format("%Y-%m-%d").to_string(),
            "market_status": market_status(),
            "items": out,
        }))
    })
    .await
}

fn symbol_of(code: &str) -> String {
    if code.starts_with("399") {
        format!("sz{code}")
    } else {
        format!("sh{code}")
    }
}

async fn kline(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<KlineQuery>,
) -> AppResult<Json<Value>> {
    let days = match q.days.as_deref() {
        None => 240i64,
        Some(raw) => crate::extract::pydantic_int_range("days", raw, 30, 750)?,
    };
    let code = q.code.clone();
    cached_ok(
        &state,
        "api:indices",
        "kline",
        json!({"code": code, "days": days}),
        3600,
        || async {
            let sym = symbol_of(&code);
            let data = get_json(
                &state,
                "https://web.ifzq.gtimg.cn/appstock/app/fqkline/get",
                &[("param", format!("{sym},day,,,{days},qfq"))],
                2,
            )
            .await
            .map_err(|e| AppError::bad_gateway(format!("指数日K暂不可用：{e}")))?;
            let node = data
                .get("data")
                .and_then(|d| d.get(&sym))
                .cloned()
                .unwrap_or(Value::Null);
            let rows = node
                .get("day")
                .or_else(|| node.get("qfqday"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut out: Vec<Value> = Vec::new();
            for row in rows {
                let Some(a) = row.as_array() else { continue };
                if a.len() < 6 {
                    continue;
                }
                let f = |i: usize| a.get(i).and_then(Value::as_str);
                let date = f(0).unwrap_or("").replace('-', "");
                let opt = |v: Option<f64>| v.map(Value::from).unwrap_or(Value::Null);
                out.push(json!({
                    "code": code,
                    "date": date,
                    "open": opt(fl(f(1))),
                    "close": opt(fl(f(2))),
                    "high": opt(fl(f(3))),
                    "low": opt(fl(f(4))),
                    "volume": opt(fl(f(5))),
                    "amount": opt(if a.len() > 6 { fl(f(6)) } else { None }),
                }));
            }
            Ok(json!({"code": code, "kline": out}))
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_symbol_rules() {
        assert_eq!(symbol_of("399001"), "sz399001");
        assert_eq!(symbol_of("000001"), "sh000001");
        assert_eq!(symbol_of("000688"), "sh000688");
    }

    #[test]
    fn float_placeholders() {
        assert_eq!(fl(Some("12.5")), Some(12.5));
        assert_eq!(fl(Some("-")), None);
        assert_eq!(fl(Some("")), None);
        assert_eq!(fl(None), None);
    }

    #[test]
    fn http_error_text_matches_requests_style() {
        assert_eq!(
            requests_http_error(
                axum::http::StatusCode::NOT_IMPLEMENTED,
                "https://web.ifzq.gtimg.cn/appstock/app/fqkline/get?param=sh000001%2Cday%2C%2C%2C30%2Cqfq"
            ),
            "501 Server Error: Not Implemented for url: https://web.ifzq.gtimg.cn/appstock/app/fqkline/get?param=sh000001%2Cday%2C%2C%2C30%2Cqfq"
        );
        assert_eq!(
            requests_http_error(axum::http::StatusCode::BAD_REQUEST, "https://x/y"),
            "400 Client Error: Bad Request for url: https://x/y"
        );
    }
}
