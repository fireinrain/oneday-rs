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

    let app = Router::new()
        .merge(api)
        // 前端已编译进二进制（build.rs 打包 web/vite-app/dist），不再依赖磁盘目录
        .fallback(crate::web::static_handler)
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
