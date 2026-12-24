//! 登录鉴权接口：`/api/auth/login|logout|me`。
use std::net::SocketAddr;

use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::AppError;
use crate::extract::ApiJson;
use crate::response::success;
use crate::security::{self, MaybeAuthUser};
use crate::state::AppState;

#[derive(Debug, Deserialize, Default)]
pub struct LoginRequest {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub username: String,
}

fn auth_header(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/me", get(me))
}

/// 客户端 IP：优先反向代理（nginx）写入的 X-Forwarded-For 第一段，其次连接地址
/// （对齐源 `routers/auth.py::client_ip`）。
fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> String {
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if !xff.is_empty() {
            return xff.split(',').next().unwrap_or("").trim().to_string();
        }
    }
    peer.ip().to_string()
}

async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(req): ApiJson<LoginRequest>,
) -> Result<Json<Value>, AppError> {
    // Python: account = (req.username or req.email).strip()
    let raw_account = if !req.username.is_empty() {
        &req.username
    } else {
        &req.email
    };
    let account = raw_account.trim().to_string();
    let ip = client_ip(&headers, peer);
    let wait = state.login_guard.retry_after(&ip, &account);
    if wait > 0 {
        return Err(AppError::Http(
            429,
            format!("登录尝试过多，请 {wait} 秒后再试"),
        ));
    }
    if account.is_empty() || req.password.is_empty() {
        state.login_guard.fail(&ip, &account);
        return Err(AppError::unauthorized("账号或密码错误"));
    }
    let Some(user) = security::find_by_account(&state, &account).await? else {
        state.login_guard.fail(&ip, &account);
        return Err(AppError::unauthorized("账号或密码错误"));
    };
    let hash = user
        .get("password_hash")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !security::verify_password(&req.password, hash) {
        state.login_guard.fail(&ip, &account);
        return Err(AppError::unauthorized("账号或密码错误"));
    }
    let Some(p) = security::principal_of(&user) else {
        return Err(AppError::forbidden("账号已停用"));
    };
    state.login_guard.success(&ip, &account);
    let uid = user.get("id").and_then(Value::as_i64).unwrap_or(0);
    let token = security::create_session(&state, uid).await?;
    security::touch_login(&state, uid).await?;
    let mut payload = p.payload();
    if let Value::Object(ref mut m) = payload {
        m.insert("token".into(), json!(token));
    }
    Ok(success(payload))
}

async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let token = security::read_token(auth_header(&headers));
    security::delete_session(&state, &token).await?;
    Ok(crate::response::success_msg(Value::Null, "已退出登录"))
}

async fn me(MaybeAuthUser(p): MaybeAuthUser) -> Result<Json<Value>, AppError> {
    match p {
        None => Ok(success(json!({
            "role": "guest",
            "permissions": [],
            "is_super_admin": false,
            "email": null,
            "username": null,
            "display_name": null,
        }))),
        Some(p) => Ok(success(p.payload())),
    }
}
