//! 内嵌前端静态资源服务（编译期由 `build.rs` 把 `web/vite-app/dist` 打包进二进制）。
//!
//! 行为与原 `ServeDir + ServeFile(index.html)` 一致：精确命中返回文件，否则回退 `index.html`
//! （SPA 路由 fallback）；`/api/*` 由 API 路由处理，不会到这里（除未匹配的兜底 404）。
use axum::body::Body;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

include!(concat!(env!("OUT_DIR"), "/embedded_web.rs"));

/// 按扩展名推断 Content-Type。
pub fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "map" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn lookup(path: &str) -> Option<&'static [u8]> {
    EMBEDDED_WEB
        .iter()
        .find(|(p, _)| *p == path)
        .map(|(_, b)| *b)
}

/// 仅解码 %XX（非法序列保留原字符）。
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 内嵌文件数量（调试/测试用）。
pub fn embedded_file_count() -> usize {
    EMBEDDED_WEB.len()
}

/// SPA 静态资源入口。
pub async fn static_handler(uri: Uri) -> Response {
    let rel = percent_decode(uri.path().trim_start_matches('/'));
    let rel = if rel.is_empty() {
        "index.html".to_string()
    } else {
        rel
    };
    if let Some(bytes) = lookup(&rel) {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, content_type(&rel))],
            Body::from(bytes),
        )
            .into_response();
    }
    // SPA fallback：非 /api 路径回退 index.html
    if let Some(index) = lookup("index.html") {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            Body::from(index),
        )
            .into_response();
    }
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        Body::from("前端资源未内嵌（构建时缺少 web/vite-app/dist）"),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types() {
        assert_eq!(content_type("index.html"), "text/html; charset=utf-8");
        assert_eq!(
            content_type("assets/index.js"),
            "application/javascript; charset=utf-8"
        );
        assert_eq!(content_type("a.css"), "text/css; charset=utf-8");
        assert_eq!(content_type("favicon.svg"), "image/svg+xml");
        assert_eq!(content_type("x.wasm"), "application/wasm");
        assert_eq!(content_type("noext"), "application/octet-stream");
    }

    #[test]
    fn percent_decode_handles_encoded_and_invalid() {
        assert_eq!(percent_decode("assets/a%20b.js"), "assets/a b.js");
        assert_eq!(percent_decode("bad%zz"), "bad%zz");
    }

    #[test]
    fn dist_is_embedded_when_built() {
        // 若构建时存在 web/vite-app/dist，则至少应包含 index.html
        let dist = concat!(env!("CARGO_MANIFEST_DIR"), "/web/vite-app/dist/index.html");
        if std::path::Path::new(dist).exists() {
            assert!(lookup("index.html").is_some());
            assert!(embedded_file_count() >= 1);
        }
    }
}
