//! 应用装配：中间件、路由注册、SPA 静态托管。
use axum::extract::{Request, State};
use axum::http::{header::HeaderName, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use serde_json::json;
use tower::ServiceBuilder;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::trace::TraceLayer;

use crate::modules;
use crate::state::AppState;

/// 无需登录的 API 路径（对齐源 `app/main.py::_PUBLIC_API_PATHS`）。
const PUBLIC_API_PATHS: [&str; 7] = [
    "/api/health",
    "/api/ready",
    "/api/docs",
    "/api/openapi.json",
    "/api/auth/login",
    "/api/auth/logout",
    "/api/auth/me",
];

/// 全站登录门禁（对齐源 `app/main.py::require_login`）：
/// `/api/*` 除登录流程、探活与接口文档外都要求登录；权限点仍由各路由自己的权限检查负责（403）。
/// 未匹配到任何路由的 `/api/*` 由兜底 404 处理（不经过本门禁，与 FastAPI 一致）。
async fn require_login(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    // 全网热度列表/代理由 iframe 直接加载，子资源请求不携带 Authorization（对齐源 `main.py`）
    if path == "/api/hot-rank/heat-list" || path.starts_with("/api/hot-rank/heat-proxy/") {
        return next.run(req).await;
    }
    if path.starts_with("/api/") && !PUBLIC_API_PATHS.contains(&path) {
        let auth = req
            .headers()
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        let token = crate::security::read_token(auth);
        match crate::security::resolve_token(&state, &token).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"code": 401, "message": "需要登录", "data": null})),
                )
                    .into_response();
            }
            Err(e) => return e.into_response(),
        }
    }
    next.run(req).await
}

pub fn build_app(state: AppState) -> Router {
    // 对齐源 `main.py`：CORS 默认不启用（前端与 API 同源托管），仅配置来源时开启。
    let cors_origins: Vec<axum::http::HeaderValue> = state
        .config
        .cors_allow_origins
        .iter()
        .filter_map(|o| match axum::http::HeaderValue::from_str(o) {
            Ok(v) => Some(v),
            Err(_) => {
                tracing::warn!("忽略非法 CORS 来源：{o}");
                None
            }
        })
        .collect();

    let api_routes = Router::new()
        .merge(modules::system::router())
        .merge(modules::auth::router())
        .merge(modules::users::router())
        .merge(modules::review::router())
        .merge(modules::watch::router())
        .merge(modules::fundflow::router())
        .merge(modules::track::router())
        .merge(modules::game::router())
        .merge(modules::portfolio::router())
        .merge(modules::diary::router())
        .merge(modules::report::router())
        .merge(modules::strategy::router())
        .merge(modules::data_admin::router())
        .merge(modules::hot_rank::router())
        .merge(modules::live::router())
        .merge(modules::auction::router())
        .merge(modules::nationaltm::router())
        .merge(modules::xuanxue::router())
        .merge(modules::wencai::router())
        .layer(from_fn_with_state(state.clone(), require_login));
    // 兜底 404 路由在门禁 layer 之后追加，因此不受登录门禁约束
    let api = Router::new()
        .merge(api_routes)
        .route("/api", any(modules::system::api_not_found))
        .route("/api/{*rest}", any(modules::system::api_not_found))
        .with_state(state.clone());

    let request_id_header = HeaderName::from_static("x-request-id");
    let middleware = ServiceBuilder::new()
        .layer(SetRequestIdLayer::new(
            request_id_header.clone(),
            MakeRequestUuid,
        ))
        .layer(PropagateRequestIdLayer::new(request_id_header))
        .layer(TraceLayer::new_for_http())
        .layer(CompressionLayer::new())
        .layer(CatchPanicLayer::custom(|_| {
            tracing::error!("请求处理发生 panic，已兜底为 500");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"code": 500, "message": "服务器内部错误", "data": null})),
            )
                .into_response()
        }));

    let serve_web = state.config.serve_web;
    let app = Router::new()
        .merge(api)
        // 构建时始终内嵌前端；运行时由 [web].enabled / WEB_ENABLED 决定是否挂载静态资源与 SPA fallback。
        // 纯 API 模式下非 API 路径统一 404（JSON 信封），不影响 /api/*、/api/docs、/api/health 等。
        .fallback(move |uri: axum::http::Uri| async move {
            if serve_web {
                crate::web::static_handler(uri).await
            } else {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({"code": 404, "message": "Not Found", "data": null})),
                )
                    .into_response()
            }
        })
        .layer(middleware);

    if cors_origins.is_empty() {
        app
    } else {
        app.layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::list(cors_origins))
                .allow_methods(Any)
                .allow_headers(Any),
        )
    }
}

#[allow(dead_code)]
fn _request_marker(_r: Request<axum::body::Body>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    async fn test_state(tag: &str, serve_web: bool) -> AppState {
        let dir = std::env::temp_dir().join(format!(
            "oneday-app-web-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg =
            crate::config::Config::for_test(&dir, format!("sqlite://{}/stock.db", dir.display()));
        cfg.serve_web = serve_web;
        AppState::new(cfg).await.unwrap()
    }

    #[tokio::test]
    async fn web_mode_can_be_disabled_for_pure_api_and_default_serves_embedded_spa() {
        let pure_state = test_state("pure", false).await;
        let pure = build_app(pure_state);
        // 纯 API 模式：/、/index.html、SPA 路径均 404 JSON；API 与文档不受影响
        for uri in ["/", "/index.html", "/some/spa/path"] {
            let resp = pure
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri}");
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["code"], 404);
            assert_eq!(v["message"], "Not Found");
        }
        let resp = pure
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let resp = pure
            .oneshot(
                Request::builder()
                    .uri("/api/docs")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let web_state = test_state("web", true).await;
        let web = build_app(web_state);
        let resp = web
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        if crate::web::embedded_file_count() > 0 {
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(resp
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .contains("text/html"));
            // SPA fallback 仍返回 index.html
            let resp2 = web
                .oneshot(
                    Request::builder()
                        .uri("/some/spa/path")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp2.status(), StatusCode::OK);
        } else {
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        }
    }
}
