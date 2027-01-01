//! 问财 11 条路由（全部要求 pick:run 权限）。
use axum::extract::State;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::extract::{ApiJson, ApiPath};
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;

use super::{service, store};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/wencai/query", post(query))
        .route(
            "/api/wencai/favorites",
            get(list_favorites).post(add_favorite),
        )
        .route("/api/wencai/favorites/{fid}", delete(delete_favorite))
        .route(
            "/api/wencai/subscriptions",
            get(list_subscriptions).post(create_subscription),
        )
        .route(
            "/api/wencai/subscriptions/{sid}",
            get(subscription_detail)
                .put(update_subscription)
                .delete(delete_subscription),
        )
        .route(
            "/api/wencai/subscriptions/{sid}/run",
            post(run_subscription),
        )
        .route(
            "/api/wencai/subscriptions/{sid}/runs/{rid}",
            get(run_detail),
        )
}

async fn query(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<Value>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let v = service::query(&state, &body).await?;
    Ok(success(v))
}

async fn list_favorites(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let rows = store::list_favorites(&state).await?;
    let items: Vec<Value> = rows.iter().map(store::favorite_view).collect();
    Ok(success(json!({"items": items})))
}

async fn add_favorite(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<Value>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let v = service::add_favorite(&state, &body).await?;
    Ok(success(v))
}

async fn delete_favorite(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(fid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    if fid <= 0 {
        return Err(AppError::unprocessable("收藏 ID 无效"));
    }
    let n = store::delete_favorite(&state, fid).await?;
    if n == 0 {
        return Err(AppError::not_found("收藏不存在或已被删除"));
    }
    Ok(success(json!({"deleted": true})))
}

async fn list_subscriptions(
    State(state): State<AppState>,
    user: AuthUser,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let rows = store::list_subscriptions(&state).await?;
    let items: Vec<Value> = rows.iter().map(store::subscription_view).collect();
    Ok(success(json!({"items": items})))
}

async fn create_subscription(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<Value>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let v = service::create_subscription(&state, &body).await?;
    Ok(success(v))
}

async fn update_subscription(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(sid): ApiPath<i64>,
    ApiJson(body): ApiJson<Value>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let v = service::update_subscription(&state, sid, &body).await?;
    Ok(success(v))
}

async fn delete_subscription(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(sid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    if sid <= 0 {
        return Err(AppError::unprocessable("策略订阅 ID 无效"));
    }
    let Some(_row) = store::get_subscription(&state, sid).await? else {
        return Err(AppError::not_found("策略订阅不存在或已被删除"));
    };
    let n = store::delete_subscription(&state, sid).await?;
    if n == 0 {
        return Err(AppError::not_found("策略订阅不存在或已被删除"));
    }
    Ok(success(json!({"deleted": true})))
}

async fn run_subscription(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(sid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let v = service::run_subscription(&state, sid).await?;
    Ok(success(v))
}

async fn subscription_detail(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(sid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let v = service::subscription_detail(&state, sid).await?;
    Ok(success(v))
}

async fn run_detail(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath((sid, rid)): ApiPath<(i64, i64)>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let v = service::run_detail(&state, sid, rid).await?;
    Ok(success(v))
}
