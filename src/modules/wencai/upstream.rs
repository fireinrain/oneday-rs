//! 问财上游客户端：基于 [`wencai_rs`] crate（同花顺问财公开查询协议，pywencai 协议移植）。
//!
//! 本模块只做三件事：
//! 1. 把 App 配置/环境变量映射为 `wencai_rs::Options` 并按配置指纹复用 `Client`（Cookie/v token 会话）；
//! 2. 调用 `Client::query_with_options` 单页取数；
//! 3. 把 `wencai_rs::Result` 转为既有 `UpstreamData`，把 `wencai_rs::Error` 映射为原有业务错误码与文案。
//!
//! 旧的 hexin-v 编码、会话预热、robot/dataList 请求与页面解析实现已全部移除，由 crate 承担。
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use wencai_rs::{Client, Error as WencaiError, Options, QueryOptions};

const DEFAULT_BASE_URL: &str = "https://www.iwencai.com";

#[derive(Debug)]
pub struct UpstreamError {
    pub status: u16,
    pub message: String,
}

impl UpstreamError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

#[derive(Debug)]
pub struct UpstreamData {
    pub total: Option<i64>,
    pub column_meta: BTreeMap<String, Value>,
    pub column_order: Vec<String>,
    pub rows: Vec<Map<String, Value>>,
}

#[derive(Clone)]
pub struct WencaiSettings {
    pub cookie: String,
    pub proxy_url: String,
    pub timeout_sec: u64,
    pub min_interval_ms: i64,
    pub max_retries: i64,
}

static SETTINGS: OnceLock<WencaiSettings> = OnceLock::new();

pub fn init_settings(s: WencaiSettings) {
    let _ = SETTINGS.set(s);
}

fn settings() -> WencaiSettings {
    SETTINGS.get().cloned().unwrap_or(WencaiSettings {
        cookie: String::new(),
        proxy_url: String::new(),
        timeout_sec: 25,
        min_interval_ms: 500,
        max_retries: 1,
    })
}

fn cfg_or_env(env_key: &str, configured: &str) -> String {
    std::env::var(env_key)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| configured.to_string())
}

struct CachedClient {
    fingerprint: String,
    client: Client,
}

static CLIENT_CACHE: OnceLock<Mutex<Option<CachedClient>>> = OnceLock::new();

fn hash_cookie(cookie: &str) -> String {
    let digest = Sha256::digest(cookie.as_bytes());
    hex::encode(digest)
}

fn build_options() -> (String, Options) {
    let s = settings();
    let base_url = std::env::var("WENCAI_BASE_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
    let allow_http = base_url.starts_with("http://");
    let cookie = cfg_or_env("WENCAI_COOKIE", &s.cookie);
    let proxy_raw = cfg_or_env("WENCAI_PROXY_URL", &s.proxy_url);
    let proxy_url = if proxy_raw.trim().is_empty() {
        None
    } else if let Some(rest) = proxy_raw.trim().strip_prefix("socks5h://") {
        // wencai-rs / url 只接受 socks5；兼容旧配置里的 socks5h 写法。
        Some(format!("socks5://{rest}"))
    } else {
        Some(proxy_raw.trim().to_string())
    };
    let timeout_sec = cfg_or_env("WENCAI_TIMEOUT_SEC", &s.timeout_sec.to_string())
        .parse::<u64>()
        .unwrap_or(s.timeout_sec)
        .clamp(1, 120);
    let min_interval_ms = cfg_or_env("WENCAI_MIN_INTERVAL_MS", &s.min_interval_ms.to_string())
        .parse::<i64>()
        .unwrap_or(s.min_interval_ms)
        .max(0);
    let max_retries = cfg_or_env("WENCAI_MAX_RETRIES", &s.max_retries.to_string())
        .parse::<i64>()
        .unwrap_or(s.max_retries)
        .max(0);
    let fingerprint = format!(
        "{}|{}|{}|{}|{}|{}|{}",
        base_url,
        hash_cookie(&cookie),
        proxy_url.as_deref().unwrap_or(""),
        timeout_sec,
        min_interval_ms,
        max_retries,
        allow_http
    );
    let mut opts = Options {
        base_url,
        cookie,
        allow_http,
        timeout: Duration::from_secs(timeout_sec),
        min_request_interval: Duration::from_millis(min_interval_ms as u64),
        proxy_url,
        ..Default::default()
    };
    if max_retries <= 0 {
        opts.disable_retries = true;
        opts.max_retries = 0;
    } else {
        opts.disable_retries = false;
        opts.max_retries = max_retries as u32;
    }
    (fingerprint, opts)
}

fn client() -> Result<Client, UpstreamError> {
    let (fingerprint, opts) = build_options();
    let cell = CLIENT_CACHE.get_or_init(|| Mutex::new(None));
    {
        let guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.as_ref() {
            if cached.fingerprint == fingerprint {
                return Ok(cached.client.clone());
            }
        }
    }
    let client = Client::new(opts)
        .map_err(|e| UpstreamError::new(502, format!("问财查询失败，请稍后重试：{e}")))?;
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(CachedClient {
        fingerprint,
        client: client.clone(),
    });
    Ok(client)
}

/// 等价于原 `app/wencai.py::_map_upstream_error` 的错误映射。
pub fn map_error_text(text: &str) -> UpstreamError {
    let low = text.to_lowercase();
    if text.contains("没有解析到组件")
        || text.contains("未解析到组件")
        || low.contains("no components")
        || low.contains("no recognized components")
    {
        return UpstreamError::new(
            502,
            "问财没有返回可识别的结果，可能问句无法解析或接口已变化",
        );
    }
    if low.contains("403") || text.contains("风控") || low.contains("anti") {
        return UpstreamError::new(
            429,
            "问财拒绝了本次请求（触发访问限制），请稍后重试；如已配置 WENCAI_COOKIE 请确认 Cookie 仍然有效",
        );
    }
    if low.contains("401") || text.contains("要求登录") {
        return UpstreamError::new(
            429,
            "问财要求登录或拒绝了请求，请在服务端配置有效的 WENCAI_COOKIE 后重试",
        );
    }
    if low.contains("429") {
        return UpstreamError::new(429, "问财访问过于频繁，请稍后再试");
    }
    if text.contains("status_code=")
        || text.contains("无法识别")
        || text.contains("问财接口返回错误")
    {
        let cut: String = text.chars().take(120).collect();
        return UpstreamError::new(422, format!("问财无法处理该问句：{cut}"));
    }
    if let Ok(re) = regex::Regex::new(r"HTTP\s+(\d{3})") {
        if let Some(c) = re.captures(text) {
            return UpstreamError::new(
                502,
                format!("问财接口暂时不可用（HTTP {}），请稍后重试", &c[1]),
            );
        }
    }
    UpstreamError::new(502, "问财查询失败，请稍后重试")
}

fn map_wencai_error(err: &WencaiError) -> UpstreamError {
    match err {
        WencaiError::NoComponents => UpstreamError::new(
            502,
            "问财没有返回可识别的结果，可能问句无法解析或接口已变化",
        ),
        _ => map_error_text(&err.to_string()),
    }
}

fn convert_result(res: wencai_rs::Result) -> UpstreamData {
    let components = res.components.unwrap_or_default();
    let comp = components
        .iter()
        .find(|c| c.get("show_type").and_then(Value::as_str) == Some("xuangu_tableV1"))
        .or_else(|| components.first());
    let mut column_meta: BTreeMap<String, Value> = BTreeMap::new();
    let mut meta_order: Vec<String> = Vec::new();
    if let Some(cols) = comp
        .and_then(|c| c.pointer("/data/columns"))
        .and_then(Value::as_array)
    {
        for c in cols {
            if let Some(k) = c
                .get("key")
                .and_then(Value::as_str)
                .filter(|k| !k.is_empty())
            {
                if !meta_order.iter().any(|x| x == k) {
                    meta_order.push(k.to_string());
                }
                column_meta.insert(k.to_string(), c.clone());
            }
        }
    }
    let rows = res.rows;
    let mut row_keys: BTreeSet<String> = BTreeSet::new();
    for r in &rows {
        for k in r.keys() {
            row_keys.insert(k.clone());
        }
    }
    let mut column_order: Vec<String> = meta_order
        .into_iter()
        .filter(|k| row_keys.contains(k))
        .collect();
    for k in row_keys {
        if !column_order.contains(&k) {
            column_order.push(k);
        }
    }
    UpstreamData {
        total: if res.row_count > 0 {
            Some(res.row_count)
        } else {
            None
        },
        column_meta,
        column_order,
        rows,
    }
}

pub async fn query_upstream(
    question: &str,
    query_type: &str,
    page: i64,
    per_page: i64,
    sort_key: &str,
    sort_order: &str,
) -> Result<UpstreamData, UpstreamError> {
    let client = client()?;
    let opts = QueryOptions {
        query_type: query_type.to_string(),
        page: page.max(1),
        per_page: per_page.clamp(1, 100) as usize,
        loop_all: false,
        max_pages: 1,
        find: Vec::new(),
        pro: false,
        no_detail: false,
        sort_key: sort_key.to_string(),
        sort_order: sort_order.to_string(),
    };
    match client.query_with_options(question, opts).await {
        Ok(res) => Ok(convert_result(res)),
        Err(WencaiError::NoRows) => Ok(UpstreamData {
            total: None,
            column_meta: BTreeMap::new(),
            column_order: Vec::new(),
            rows: Vec::new(),
        }),
        Err(e) => Err(map_wencai_error(&e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, routing::post, Json, Router};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn mock_server(
        mode: &'static str,
        calls: Arc<AtomicUsize>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let comp = json!({
            "show_type": "xuangu_tableV1",
            "cid": "comp-1",
            "puuid": "uuid-1",
            "data": {
                "meta": {"extra": {"row_count": 1, "condition": "cond-1"}},
                "columns": [
                    {"key": "股票代码", "index_name": "股票代码", "type": "STR"},
                    {"key": "最新价", "index_name": "最新价", "type": "DOUBLE", "unit": "元"}
                ]
            },
            "config": {"other_info": {"footer_info": {"url": "/screener/result?query_id=q-offline"}}}
        });
        let content = json!({"components": [comp]}).to_string();
        let robot_body = json!({
            "status_code": 0,
            "data": {"answer": [{"txt": [{"content": content}]}]}
        });
        let datalist_body = json!({
            "status_code": 0,
            "answer": {"components": [{"data": {"datas": []}}]}
        });
        let datalist_rows = json!({
            "status_code": 0,
            "answer": {"components": [{"data": {"datas": [
                {"股票代码": "600000", "股票简称": "浦发银行", "最新价": "10.50"}
            ]}}]}
        });
        let calls_datalist = calls.clone();
        let app = Router::new()
            .route(
                "/screener",
                get(|| async {
                    (
                        [("set-cookie", "other_uid=offline_uid; Path=/")],
                        "TOKEN_SERVER_TIME=1700000000;",
                    )
                }),
            )
            .route(
                "/unifiedwap/unified-wap/v2/result/get-robot-data",
                post(move || {
                    let calls = calls.clone();
                    let body = robot_body.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Json(body)
                    }
                }),
            )
            .route(
                "/gateway/urp/v7/landing/getDataList",
                post(move || {
                    let calls = calls_datalist.clone();
                    let body_ok = datalist_rows.clone();
                    let body_empty = datalist_body.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        if mode == "empty" {
                            Json(body_empty)
                        } else {
                            Json(body_ok)
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), server)
    }

    async fn use_base(base: &str, retries: &str) {
        std::env::set_var("WENCAI_BASE_URL", base);
        std::env::set_var("WENCAI_MIN_INTERVAL_MS", "0");
        std::env::set_var("WENCAI_MAX_RETRIES", retries);
        std::env::remove_var("WENCAI_PROXY_URL");
        std::env::remove_var("WENCAI_COOKIE");
    }

    #[tokio::test]
    async fn wencai_rs_mock_query_maps_result_and_empty_rows() {
        let _g = ENV_LOCK.lock().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let (base, server) = mock_server("ok", calls.clone()).await;
        use_base(&base, "0").await;
        let up = query_upstream("今日涨停", "stock", 1, 20, "", "")
            .await
            .unwrap();
        assert_eq!(up.total, Some(1));
        assert_eq!(
            up.column_order,
            vec![
                "股票代码".to_string(),
                "最新价".to_string(),
                "股票简称".to_string()
            ]
        );
        assert_eq!(up.rows.len(), 1);
        assert_eq!(
            up.rows[0].get("股票简称").and_then(Value::as_str),
            Some("浦发银行")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // 复用缓存 Client：第二次查询不再新建客户端但会再走 mock 上游。
        let up2 = query_upstream("今日涨停", "stock", 1, 20, "", "")
            .await
            .unwrap();
        assert_eq!(up2.rows.len(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        server.abort();

        let calls2 = Arc::new(AtomicUsize::new(0));
        let (base2, server2) = mock_server("empty", calls2).await;
        use_base(&base2, "0").await;
        let empty = query_upstream("无结果", "stock", 1, 20, "", "")
            .await
            .unwrap();
        assert!(empty.rows.is_empty());
        assert_eq!(empty.total, None);
        assert!(empty.column_order.is_empty());
        server2.abort();
        std::env::remove_var("WENCAI_BASE_URL");
    }

    #[test]
    fn error_text_mapping_matches_source_rules() {
        let e = map_error_text("wencai: response contains no recognized components");
        assert_eq!(e.status, 502);
        assert!(e.message.contains("没有返回可识别的结果"));
        let e = map_error_text("wencai: request rejected (HTTP 403)");
        assert_eq!(e.status, 429);
        assert!(e.message.contains("触发访问限制"));
        let e = map_error_text("wencai: HTTP 401 from https://www.iwencai.com");
        assert_eq!(e.status, 429);
        assert!(e.message.contains("WENCAI_COOKIE"));
        let e = map_error_text("wencai: HTTP 429 from https://www.iwencai.com");
        assert_eq!(e.status, 429);
        assert!(e.message.contains("访问过于频繁"));
        let e = map_error_text("wencai: business error status_code=17: unsupported");
        assert_eq!(e.status, 422);
        assert!(e.message.starts_with("问财无法处理该问句："));
        let e = map_error_text("wencai: HTTP 500 from https://www.iwencai.com");
        assert_eq!(e.status, 502);
        assert!(e.message.contains("HTTP 500"));
        let e = map_error_text("wencai: network timeout: timed out");
        assert_eq!(e.status, 502);
        assert_eq!(e.message, "问财查询失败，请稍后重试");
    }

    #[tokio::test]
    async fn upstream_403_maps_to_antibot_without_retry() {
        let _g = ENV_LOCK.lock().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for = calls.clone();
        let app = Router::new().route(
            "/screener",
            get(move || {
                let calls = calls_for.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    (axum::http::StatusCode::FORBIDDEN, "forbidden")
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        use_base(&format!("http://{addr}"), "3").await;
        let err = query_upstream("今日涨停", "stock", 1, 20, "", "")
            .await
            .unwrap_err();
        assert_eq!(err.status, 429);
        assert!(err.message.contains("触发访问限制"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.abort();
        std::env::remove_var("WENCAI_BASE_URL");
    }
}
