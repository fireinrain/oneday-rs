//! 全网热度列表同源反向代理（对齐源 `routers/hot_rank.py` 的 heat-list / heat-proxy）。
use std::sync::OnceLock;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, Request};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

const HEAT_ORIGIN: &str = "http://wzslinker.top";
fn heat_origin() -> String {
    std::env::var("HEAT_ORIGIN")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| HEAT_ORIGIN.to_string())
}
const HEAT_PAGE: &str =
    "/companys/%E6%83%85%E7%BB%AA%E4%B8%BA%E7%8E%8B-01%E5%85%AB%E4%B8%80%E7%83%AD%E6%A6%9C.html";
const HEAT_PREFIX: &str = "/api/hot-rank/heat-proxy";
const HEAT_MAX_RESP: usize = 12 << 20;
const HEAT_MAX_REQ: usize = 512 << 10;
const HEAT_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const PAGE_FAIL_TEXT: &str = "全网热度列表暂时无法加载，请稍后重试";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/hot-rank/heat-list", get(heat_list))
        .route(
            "/api/hot-rank/heat-proxy/{*subpath}",
            get(heat_proxy).head(heat_proxy).post(heat_proxy_post),
        )
}

fn client() -> Result<&'static reqwest::Client, AppError> {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = C.get() {
        return Ok(c);
    }
    let c = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| AppError::bad_gateway("代理请求失败"))?;
    let _ = C.set(c);
    C.get().ok_or_else(|| AppError::bad_gateway("代理请求失败"))
}

fn heat_allowed(path: &str) -> bool {
    if path.is_empty() || path.contains("..") || path.contains('\\') {
        return false;
    }
    path.starts_with("/companys/") || path.starts_with("/js/") || path == "/favicon.ico"
}

fn check_heat_proxy_path(subpath: &str) -> AppResult<String> {
    let target = format!("/{}", subpath.trim_start_matches('/'));
    if !heat_allowed(&target) {
        return Err(AppError::not_found("Not Found"));
    }
    Ok(target)
}

/// 与源 `quote(target_path, safe="/-_.~%")` 一致。
fn quote_heat_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 16);
    for &b in path.as_bytes() {
        let safe =
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b'%');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn heat_rewrite(data: &[u8], content_type: &str, path: &str) -> Vec<u8> {
    let ct = content_type.to_ascii_lowercase();
    let lp = path.to_ascii_lowercase();
    let rewritable = ct.contains("text/html")
        || ct.contains("text/css")
        || ct.contains("javascript")
        || ct.contains("ecmascript")
        || lp.ends_with(".html")
        || lp.ends_with(".css")
        || lp.ends_with(".js");
    if !rewritable {
        return data.to_vec();
    }
    let text = String::from_utf8_lossy(data).into_owned();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 64);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"/companys/") {
            out.push_str(HEAT_PREFIX);
            out.push_str("/companys/");
            i += b"/companys/".len();
        } else if bytes[i..].starts_with(b"/js/") {
            out.push_str(HEAT_PREFIX);
            out.push_str("/js/");
            i += b"/js/".len();
        } else {
            let ch = text[i..].chars().next().unwrap_or('\u{FFFD}');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out.into_bytes()
}

fn page_fail() -> Response {
    (
        StatusCode::BAD_GATEWAY,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        PAGE_FAIL_TEXT,
    )
        .into_response()
}

async fn forward_heat(
    target_path: String,
    raw_query: String,
    is_page: bool,
    method: axum::http::Method,
    content_type: Option<String>,
    body: Option<Vec<u8>>,
) -> AppResult<Response> {
    if method == axum::http::Method::POST
        && body.as_ref().map(|b| b.len()).unwrap_or(0) > HEAT_MAX_REQ
    {
        return Err(AppError::payload_too_large("请求体过大"));
    }
    let url = format!(
        "{}{}{}",
        heat_origin(),
        quote_heat_path(&target_path),
        if raw_query.is_empty() {
            String::new()
        } else {
            format!("?{raw_query}")
        }
    );
    let c = match client() {
        Ok(c) => c,
        Err(_) => {
            if is_page {
                return Ok(page_fail());
            }
            return Err(AppError::bad_gateway("代理请求失败"));
        }
    };
    let m = reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut rb = c
        .request(m, &url)
        .header(reqwest::header::USER_AGENT, HEAT_UA)
        .header(
            reqwest::header::ACCEPT,
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header(reqwest::header::ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9")
        .header(reqwest::header::ORIGIN, heat_origin())
        .header(
            reqwest::header::REFERER,
            format!("{}/companys/", heat_origin()),
        );
    if method == axum::http::Method::POST {
        rb = rb
            .header(
                reqwest::header::CONTENT_TYPE,
                content_type.unwrap_or_else(|| "application/json".into()),
            )
            .body(body.unwrap_or_default());
    }
    let resp = match rb.send().await {
        Ok(r) => r,
        Err(_) => {
            if is_page {
                return Ok(page_fail());
            }
            return Err(AppError::bad_gateway("代理请求失败"));
        }
    };
    let status = resp.status();
    if is_page && status != reqwest::StatusCode::OK {
        return Ok(page_fail());
    }
    let ct_raw = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .unwrap_or("application/octet-stream")
        .to_string();
    let mut ct = ct_raw;
    if ct.starts_with("text/") && !ct.to_lowercase().contains("charset=") {
        ct.push_str("; charset=utf-8");
    }
    let cache_control = resp
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .unwrap_or("no-store")
        .to_string();
    let all = match resp.bytes().await {
        Ok(b) => b,
        Err(_) => {
            if is_page {
                return Ok(page_fail());
            }
            return Err(AppError::bad_gateway("代理请求失败"));
        }
    };
    if all.len() > HEAT_MAX_RESP {
        return Err(AppError::bad_gateway("上游响应过大"));
    }
    let data = heat_rewrite(&all, &ct, &target_path);
    let status_code = StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let body_bytes = if method == axum::http::Method::HEAD {
        Vec::new()
    } else {
        data
    };
    let mut res = Response::builder()
        .status(status_code)
        .body(Body::from(body_bytes))
        .map_err(|_| AppError::bad_gateway("代理请求失败"))?;
    if let Ok(v) = HeaderValue::from_str(&ct) {
        res.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&cache_control) {
        res.headers_mut().insert(header::CACHE_CONTROL, v);
    }
    Ok(res)
}

async fn heat_list() -> Response {
    match forward_heat(
        HEAT_PAGE.to_string(),
        String::new(),
        true,
        axum::http::Method::GET,
        None,
        None,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => e.into_response(),
    }
}

async fn heat_proxy(Path(subpath): Path<String>, req: Request) -> Result<Response, AppError> {
    let target = check_heat_proxy_path(&subpath)?;
    let query = req.uri().query().unwrap_or("").to_string();
    let method = req.method().clone();
    forward_heat(target, query, false, method, None, None).await
}

async fn heat_proxy_post(Path(subpath): Path<String>, req: Request) -> Result<Response, AppError> {
    let target = check_heat_proxy_path(&subpath)?;
    if target != "/companys/api-proxy.php" {
        return Err(AppError::method_not_allowed("Method Not Allowed"));
    }
    let query = req.uri().query().unwrap_or("").to_string();
    let ct = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let raw = axum::body::to_bytes(req.into_body(), HEAT_MAX_REQ + 1)
        .await
        .map_err(|_| AppError::payload_too_large("请求体过大"))?;
    if raw.len() > HEAT_MAX_REQ {
        return Err(AppError::payload_too_large("请求体过大"));
    }
    forward_heat(
        target,
        query,
        false,
        axum::http::Method::POST,
        ct,
        Some(raw.to_vec()),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_paths_match_source_whitelist() {
        assert!(heat_allowed("/companys/index.html"));
        assert!(heat_allowed("/js/app.js"));
        assert!(heat_allowed("/favicon.ico"));
        assert!(!heat_allowed("/"));
        assert!(!heat_allowed("/companys/../secret"));
        assert!(!heat_allowed("/companys/a\\b"));
        assert!(!heat_allowed(""));
    }

    #[test]
    fn rewrite_is_single_pass_and_prefixes_assets() {
        let data = b"<a href=\"/js/a.js\">x</a><img src=\"/companys/p.png\">";
        let out = heat_rewrite(data, "text/html; charset=utf-8", "/companys/index.html");
        let s = String::from_utf8(out).unwrap();
        assert_eq!(
            s,
            "<a href=\"/api/hot-rank/heat-proxy/js/a.js\">x</a><img src=\"/api/hot-rank/heat-proxy/companys/p.png\">"
        );
        assert!(!s.contains("heat-proxy/api/hot-rank/heat-proxy"));
        // 非文本类型不重写
        let raw = b"/js/a.js";
        assert_eq!(heat_rewrite(raw, "image/png", "/companys/a.png"), raw);
    }

    #[test]
    fn quote_path_matches_python_quote_safe() {
        assert_eq!(
            quote_heat_path("/companys/%E6%83%85.html"),
            "/companys/%E6%83%85.html"
        );
        assert_eq!(quote_heat_path("/js/a b.js"), "/js/a%20b.js");
    }
    #[tokio::test]
    async fn forward_heat_offline_fixture_contract() {
        use axum::http::StatusCode as AxStatus;
        let app = Router::new()
            .route(
                "/companys/page.html",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "text/html")],
                        "<a href=\"/js/a.js\"></a><img src=\"/companys/p.png\">",
                    )
                }),
            )
            .fallback(|| async { (AxStatus::INTERNAL_SERVER_ERROR, "upstream-error") });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        std::env::set_var("HEAT_ORIGIN", format!("http://{addr}"));
        let res = forward_heat(
            "/companys/page.html".into(),
            String::new(),
            true,
            axum::http::Method::GET,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            res.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert_eq!(text, "<a href=\"/api/hot-rank/heat-proxy/js/a.js\"></a><img src=\"/api/hot-rank/heat-proxy/companys/p.png\">");
        let fail = forward_heat(
            "/companys/missing.html".into(),
            String::new(),
            true,
            axum::http::Method::GET,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(fail.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(
            fail.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );
        let fbody = axum::body::to_bytes(fail.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(String::from_utf8(fbody.to_vec()).unwrap(), PAGE_FAIL_TEXT);
        server.abort();
    }
}
