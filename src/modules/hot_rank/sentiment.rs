//! 市场情绪指数：抓取 AShareHub 公开页内嵌的 sent_idx 日序列（对齐 `app/routers/sentiment.py`）。
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::response::success;
use crate::state::AppState;

pub const SOURCE_URL: &str = "https://asharehub.com/zh/market";
const UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
const CACHE_TTL: u64 = 600;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/sentiment/index", get(sentiment_index))
}

fn cache_key() -> String {
    crate::cache::AppCache::key("api", "sentiment/index", &json!({}))
}

fn round1(x: f64) -> f64 {
    let v = crate::modules::common::py_round(x, 1);
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

/// 从公开页 mo-data 内嵌 JSON 里取 sent_idx。
pub fn parse_sent_idx(html: &str) -> Result<Vec<Value>, String> {
    let re = regex::Regex::new(
        r#"(?s)<script\s+id="mo-data"\s+type="application/json"\s*>(.*?)</script>"#,
    )
    .map_err(|e| e.to_string())?;
    let m = re
        .captures(html)
        .ok_or_else(|| "mo-data script not found".to_string())?;
    let payload: Value = serde_json::from_str(m.get(1).map(|x| x.as_str()).unwrap_or(""))
        .map_err(|e| format!("mo-data JSON 解析失败: {e}"))?;
    let rows = payload
        .get("sent_idx")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<Value> = Vec::new();
    for r in rows {
        let Some(date) = r.get("date") else { continue };
        let Some(j) = r.get("j").and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        }) else {
            continue;
        };
        out.push(
            json!({"date": date.as_str().unwrap_or(&date.to_string()).to_string(), "j": round1(j)}),
        );
    }
    if out.is_empty() {
        return Err("sent_idx empty".to_string());
    }
    Ok(out)
}

async fn load(state: &AppState) -> Result<Value, String> {
    let r = state
        .http
        .get(SOURCE_URL)
        .header("User-Agent", UA)
        .timeout(std::time::Duration::from_secs(state.config.fetch_timeout))
        .send()
        .await
        .map_err(|e| crate::error::format_reqwest_error(&e))?;
    let r = r
        .error_for_status()
        .map_err(|e| crate::error::format_reqwest_error(&e))?;
    let html = r
        .text()
        .await
        .map_err(|e| crate::error::format_reqwest_error(&e))?;
    let rows = parse_sent_idx(&html)?;
    let as_of = rows
        .last()
        .and_then(|r| r.get("date").cloned())
        .unwrap_or(Value::Null);
    Ok(json!({"points": rows, "as_of": as_of, "source": SOURCE_URL}))
}

async fn sentiment_index(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let key = cache_key();
    if let Some(raw) = state.cache.get_string(&key).await {
        if let Ok(mut data) = serde_json::from_str::<Value>(&raw) {
            if let Value::Object(ref mut m) = data {
                m.insert("cached".into(), Value::Bool(true));
            }
            return Ok(success(data));
        }
    }
    match load(&state).await {
        Ok(mut data) => {
            if let Value::Object(ref mut m) = data {
                m.insert("cached".into(), Value::Bool(false));
            }
            state
                .cache
                .set_string(&key, &data.to_string(), CACHE_TTL)
                .await;
            Ok(success(data))
        }
        Err(e) => {
            tracing::warn!("市场情绪指数抓取失败: {e}");
            if let Some(raw) = state.cache.get_string(&key).await {
                if let Ok(mut stale) = serde_json::from_str::<Value>(&raw) {
                    if let Value::Object(ref mut m) = stale {
                        m.insert(
                            "error".into(),
                            Value::from(format!("数据源暂不可用，已回退缓存：{e}")),
                        );
                        m.insert("stale".into(), Value::Bool(true));
                    }
                    return Ok(success(stale));
                }
            }
            Err(AppError::bad_gateway(format!(
                "市场情绪指数数据暂不可用：{e}"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_embedded_sent_idx() {
        let html = r#"<html><script id="mo-data" type="application/json">{"sent_idx":[{"date":"2026-12-01","j":12.34},{"date":"2026-12-02","j":"56.78"},{"date":"bad"},{"date":"2026-12-03","j":"x"}]}</script></html>"#;
        let rows = parse_sent_idx(html).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["date"], "2026-12-01");
        assert_eq!(rows[0]["j"], 12.3);
        assert_eq!(rows[1]["j"], 56.8);
    }

    #[test]
    fn missing_script_or_empty_rows_is_error() {
        assert!(parse_sent_idx("<html></html>").is_err());
        assert!(parse_sent_idx(
            r#"<script id="mo-data" type="application/json">{"sent_idx":[]}</script>"#
        )
        .is_err());
    }

    #[test]
    fn cache_key_matches_python_make_key() {
        // Python: _make_key("api", "sentiment/index", {}) -> api/sentiment/index:<md5("{}")[:12]>
        let k = cache_key();
        assert!(k.starts_with("api/sentiment/index:"));
        assert_eq!(k.len(), "api/sentiment/index:".len() + 12);
    }
}
