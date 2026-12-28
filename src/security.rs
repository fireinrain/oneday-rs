//! 用户、角色、权限与登录会话（对齐原 `app/security.py`）。
//!
//! - 角色内置三种：super_admin / admin / viewer；角色→权限用 ROLE_PERMISSIONS 表达。
//! - 密码 PBKDF2-HMAC-SHA256 200000 轮加盐；会话落 auth_session 表，只存 token 的 sha256；
//!   7 天过期，可随时吊销。
//! - 首次启动把 config 管理员导入为内置 super_admin（幂等）；旧版稳定令牌 LEGACY_TOKEN
//!   仍识别为虚拟 super_admin（不可吊销，过渡兼容）。
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use chrono::Duration;
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::db::{self, DbVal};
use crate::error::AppError;
use crate::state::AppState;
use crate::time;

pub const SESSION_DAYS: i64 = 7;
const PBKDF2_ITER: u32 = 200_000;

pub const PERMISSIONS: [&str; 9] = [
    "user:manage",
    "data:read",
    "data:write",
    "pick:run",
    "game:play",
    "portfolio:write",
    "watchlist:write",
    "diary:write",
    "reports:read",
];

pub fn permission_label(key: &str) -> &'static str {
    // 返回静态标签
    match key {
        "user:manage" => "用户管理",
        "data:read" => "查看数据状态",
        "data:write" => "抓取/回补/补跑",
        "pick:run" => "策略选股与回测",
        "game:play" => "模拟游戏",
        "portfolio:write" => "组合模拟",
        "watchlist:write" => "自选与曾涨停观察",
        "diary:write" => "复盘日记",
        "reports:read" => "每日报告",
        _ => "",
    }
}

pub const ROLE_ORDER: [&str; 3] = ["super_admin", "admin", "viewer"];

pub fn role_label(role: &str) -> &'static str {
    match role {
        "super_admin" => "超级管理员",
        "admin" => "管理员",
        "viewer" => "只读观察员",
        _ => "",
    }
}

pub fn role_permissions(role: &str) -> Vec<&'static str> {
    match role {
        "super_admin" => PERMISSIONS.to_vec(),
        "admin" => PERMISSIONS
            .iter()
            .copied()
            .filter(|p| *p != "user:manage")
            .collect(),
        "viewer" => vec!["data:read", "reports:read"],
        _ => vec![],
    }
}

/// 角色是否合法（super_admin / admin / viewer）
pub fn valid_role(role: &str) -> bool {
    ROLE_ORDER.contains(&role)
}

#[derive(Debug, Clone)]
pub struct Principal {
    pub id: i64,
    pub username: String,
    pub email: String,
    pub role: String,
    pub display_name: String,
    pub permissions: Vec<&'static str>,
    pub is_legacy: bool,
}

impl Principal {
    pub fn has_perm(&self, perm: &str) -> bool {
        self.permissions.contains(&perm)
    }
    pub fn is_super_admin(&self) -> bool {
        self.role == "super_admin"
    }
    pub fn payload(&self) -> Value {
        let mut perms: Vec<&str> = self.permissions.clone();
        perms.sort();
        json!({
            "role": self.role,
            "email": self.email,
            "username": self.username,
            "display_name": self.display_name,
            "permissions": perms,
            "is_super_admin": self.role == "super_admin",
        })
    }
}

/// 从 Authorization 头读取 token（Bearer 或裸 token）
pub fn read_token(authorization: Option<&str>) -> String {
    let Some(a) = authorization else {
        return String::new();
    };
    let a = a.trim();
    if a.len() >= 7 && a[..7].eq_ignore_ascii_case("bearer ") {
        a[7..].trim().to_string()
    } else {
        a.to_string()
    }
}

pub fn legacy_token(admin_email: &str, admin_password: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("ffs::admin::{admin_email}::{admin_password}").as_bytes());
    hex::encode(hasher.finalize())
}

pub fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn hash_password(password: &str) -> String {
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let mut dk = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, PBKDF2_ITER, &mut dk);
    format!(
        "pbkdf2_sha256${PBKDF2_ITER}${}${}",
        hex::encode(salt),
        hex::encode(dk)
    )
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 4 || parts[0] != "pbkdf2_sha256" {
        return false;
    }
    let Ok(iters) = parts[1].parse::<u32>() else {
        return false;
    };
    let Ok(salt) = hex::decode(parts[2]) else {
        return false;
    };
    let Ok(expected) = hex::decode(parts[3]) else {
        return false;
    };
    let mut dk = vec![0u8; expected.len().max(32)];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iters, &mut dk);
    let got = &dk[..expected.len().min(dk.len())];
    constant_time_eq(got, &expected)
}

/// 常量时间字节比较（不依赖长度之外的分支；用于口令哈希与 admin legacy token）。
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn now_str() -> String {
    time::now_str()
}

fn expiry_str() -> String {
    (time::now_cn() + Duration::days(SESSION_DAYS))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

pub fn principal_of(user: &db::RowMap) -> Option<Principal> {
    let status = user
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("disabled");
    if status != "active" {
        return None;
    }
    let role_raw = user.get("role").and_then(Value::as_str).unwrap_or("viewer");
    let role = if valid_role(role_raw) {
        role_raw
    } else {
        "viewer"
    };
    Some(Principal {
        id: user.get("id").and_then(Value::as_i64).unwrap_or(0),
        username: user
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        email: user
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        role: role.to_string(),
        display_name: user
            .get("display_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| user.get("username").and_then(Value::as_str))
            .unwrap_or("")
            .to_string(),
        permissions: role_permissions(role),
        is_legacy: false,
    })
}

pub async fn resolve_token(state: &AppState, token: &str) -> Result<Option<Principal>, AppError> {
    if token.is_empty() {
        return Ok(None);
    }
    let legacy = state.legacy_token.clone();
    if !legacy.is_empty() && constant_time_eq(token.as_bytes(), legacy.as_bytes()) {
        return Ok(Some(Principal {
            id: 0,
            username: state.config.admin_email.clone(),
            email: state.config.admin_email.clone(),
            role: "super_admin".to_string(),
            display_name: "超级管理员".to_string(),
            permissions: role_permissions("super_admin"),
            is_legacy: true,
        }));
    }
    let th = hash_token(token);
    let Some(sess) = db::fetch_one(
        &state.db,
        "SELECT * FROM auth_session WHERE token_hash = ?",
        &[DbVal::Text(th)],
    )
    .await?
    else {
        return Ok(None);
    };
    let expires = sess.get("expires_at").and_then(Value::as_str).unwrap_or("");
    if expires <= now_str().as_str() {
        return Ok(None);
    }
    let uid = sess.get("user_id").and_then(Value::as_i64).unwrap_or(0);
    let Some(user) = db::fetch_one(
        &state.db,
        "SELECT * FROM users WHERE id = ?",
        &[DbVal::Int(uid)],
    )
    .await?
    else {
        return Ok(None);
    };
    Ok(principal_of(&user))
}

// ---------------------------------------------------------------- 启动种子 & 清理
pub async fn init_super_admin(state: &AppState) -> Result<(), AppError> {
    let n = db::count(&state.db, "SELECT COUNT(*) FROM users", &[]).await?;
    if n > 0 {
        return Ok(());
    }
    let now = now_str();
    db::execute(
        &state.db,
        "INSERT INTO users (username, email, password_hash, role, status, display_name, is_builtin, created_at, updated_at) \
         VALUES (?, ?, ?, 'super_admin', 'active', '超级管理员', 1, ?, ?)",
        &[
            DbVal::Text(state.config.admin_email.clone()),
            DbVal::Text(state.config.admin_email.clone()),
            DbVal::Text(hash_password(&state.config.admin_password)),
            DbVal::Text(now.clone()),
            DbVal::Text(now),
        ],
    )
    .await?;
    Ok(())
}

pub async fn purge_expired_sessions(state: &AppState) -> Result<(), AppError> {
    let now = now_str();
    db::execute(
        &state.db,
        "DELETE FROM auth_session WHERE expires_at <= ?",
        &[DbVal::Text(now)],
    )
    .await?;
    Ok(())
}

// ---------------------------------------------------------------- 用户 CRUD
pub async fn list_users(state: &AppState) -> Result<Vec<db::RowMap>, AppError> {
    db::fetch_all(&state.db, "SELECT * FROM users ORDER BY id", &[]).await
}

pub async fn get_user(state: &AppState, uid: i64) -> Result<Option<db::RowMap>, AppError> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM users WHERE id = ?",
        &[DbVal::Int(uid)],
    )
    .await
}

pub async fn find_by_account(
    state: &AppState,
    account: &str,
) -> Result<Option<db::RowMap>, AppError> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM users WHERE username = ? OR email = ?",
        &[
            DbVal::Text(account.to_string()),
            DbVal::Text(account.to_string()),
        ],
    )
    .await
}

pub async fn create_user(
    state: &AppState,
    username: &str,
    email: &str,
    password: &str,
    role: &str,
    display_name: &str,
) -> Result<Option<db::RowMap>, AppError> {
    let now = now_str();
    let disp = if display_name.is_empty() {
        username
    } else {
        display_name
    };
    let res = db::insert(
        &state.db,
        "INSERT INTO users (username, email, password_hash, role, status, display_name, is_builtin, created_at, updated_at) \
         VALUES (?, ?, ?, ?, 'active', ?, 0, ?, ?)",
        &[
            DbVal::Text(username.to_string()),
            DbVal::Text(email.to_string()),
            DbVal::Text(hash_password(password)),
            DbVal::Text(role.to_string()),
            DbVal::Text(disp.to_string()),
            DbVal::Text(now.clone()),
            DbVal::Text(now),
        ],
    )
    .await;
    match res {
        Ok(uid) => get_user(state, uid).await,
        Err(AppError::Db(e)) if is_unique_violation(&e) => {
            Err(AppError::conflict("用户名或邮箱已存在"))
        }
        Err(e) => Err(e),
    }
}

fn is_unique_violation(e: &sqlx::Error) -> bool {
    let s = e.to_string();
    s.contains("UNIQUE constraint failed") || s.contains("constraint failed")
}

pub const USER_EDITABLE: [&str; 4] = ["email", "role", "status", "display_name"];

pub async fn update_user(
    state: &AppState,
    uid: i64,
    changes: &[(&str, String)],
) -> Result<(), AppError> {
    let mut sets = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    for (k, v) in changes {
        if !USER_EDITABLE.contains(k) {
            continue;
        }
        sets.push(format!("{k} = ?"));
        binds.push(DbVal::Text(v.clone()));
    }
    if sets.is_empty() {
        return Ok(());
    }
    sets.push("updated_at = ?".to_string());
    binds.push(DbVal::Text(now_str()));
    binds.push(DbVal::Int(uid));
    let sql = format!("UPDATE users SET {} WHERE id = ?", sets.join(", "));
    match db::execute(&state.db, &sql, &binds).await {
        Ok(_) => Ok(()),
        Err(AppError::Db(e)) if is_unique_violation(&e) => {
            Err(AppError::conflict("邮箱已被其他用户占用"))
        }
        Err(e) => Err(e),
    }
}

pub async fn delete_user(state: &AppState, uid: i64) -> Result<(), AppError> {
    db::execute(
        &state.db,
        "DELETE FROM auth_session WHERE user_id = ?",
        &[DbVal::Int(uid)],
    )
    .await?;
    db::execute(
        &state.db,
        "DELETE FROM users WHERE id = ?",
        &[DbVal::Int(uid)],
    )
    .await?;
    Ok(())
}

pub async fn set_password(state: &AppState, uid: i64, password: &str) -> Result<(), AppError> {
    db::execute(
        &state.db,
        "UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?",
        &[
            DbVal::Text(hash_password(password)),
            DbVal::Text(now_str()),
            DbVal::Int(uid),
        ],
    )
    .await?;
    Ok(())
}

pub async fn touch_login(state: &AppState, uid: i64) -> Result<(), AppError> {
    if uid == 0 {
        return Ok(());
    }
    db::execute(
        &state.db,
        "UPDATE users SET last_login_at = ? WHERE id = ?",
        &[DbVal::Text(now_str()), DbVal::Int(uid)],
    )
    .await?;
    Ok(())
}

pub async fn active_super_admin_count(state: &AppState) -> Result<i64, AppError> {
    db::count(
        &state.db,
        "SELECT COUNT(*) FROM users WHERE role = 'super_admin' AND status = 'active'",
        &[],
    )
    .await
}

pub async fn create_session(state: &AppState, user_id: i64) -> Result<String, AppError> {
    let mut raw = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw);
    // 与 secrets.token_urlsafe(32) 相同：32 字节随机数的 URL-safe Base64
    use base64::Engine;
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
    db::execute(
        &state.db,
        "INSERT INTO auth_session (token_hash, user_id, expires_at, created_at) VALUES (?, ?, ?, ?)",
        &[
            DbVal::Text(hash_token(&token)),
            DbVal::Int(user_id),
            DbVal::Text(expiry_str()),
            DbVal::Text(now_str()),
        ],
    )
    .await?;
    Ok(token)
}

pub async fn delete_session(state: &AppState, token: &str) -> Result<(), AppError> {
    if token.is_empty() {
        return Ok(());
    }
    db::execute(
        &state.db,
        "DELETE FROM auth_session WHERE token_hash = ?",
        &[DbVal::Text(hash_token(token))],
    )
    .await?;
    Ok(())
}

// ---------------------------------------------------------------- Axum 提取器
/// 强制登录提取器：无/无效 token → 401「需要登录」
#[derive(Debug, Clone)]
pub struct AuthUser(pub Principal);

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let auth = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        let token = read_token(auth);
        match resolve_token(state, &token).await? {
            Some(p) => Ok(AuthUser(p)),
            None => Err(AppError::unauthorized("需要登录")),
        }
    }
}

impl AuthUser {
    pub fn require_perm(&self, perm: &str) -> Result<(), AppError> {
        if self.0.has_perm(perm) {
            Ok(())
        } else {
            Err(AppError::forbidden("权限不足"))
        }
    }
}

/// 可选登录：无效/缺失都返回 None（/api/auth/me 用）
#[derive(Debug, Clone)]
pub struct MaybeAuthUser(pub Option<Principal>);

impl FromRequestParts<AppState> for MaybeAuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let auth = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        let token = read_token(auth);
        Ok(MaybeAuthUser(resolve_token(state, &token).await?))
    }
}
