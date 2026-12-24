//! 用户与权限管理接口（仅 super_admin）。
use axum::extract::State;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::AppError;
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::response::{paginated, success, success_msg};
use crate::security::{self, AuthUser, PERMISSIONS, ROLE_ORDER};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/users", get(list_users).post(create_user))
        .route("/api/users/options/roles", get(role_options))
        .route("/api/users/{uid}", put(update_user).delete(delete_user))
        .route("/api/users/{uid}/password", put(reset_password))
}

fn safe_user(u: &RowMap) -> Value {
    let role = u.get("role").and_then(Value::as_str).unwrap_or("viewer");
    json!({
        "id": u.get("id").cloned().unwrap_or(Value::Null),
        "username": u.get("username").cloned().unwrap_or(Value::Null),
        "email": u.get("email").cloned().unwrap_or(Value::Null),
        "display_name": u.get("display_name").and_then(Value::as_str).unwrap_or(""),
        "role": role,
        "role_label": security::role_label(role),
        "status": u.get("status").and_then(Value::as_str).unwrap_or("active"),
        "is_builtin": u.get("is_builtin").and_then(Value::as_i64).unwrap_or(0) != 0
            || u.get("is_builtin").and_then(Value::as_bool).unwrap_or(false),
        "last_login_at": u.get("last_login_at").cloned().unwrap_or(Value::Null),
        "created_at": u.get("created_at").cloned().unwrap_or(Value::Null),
    })
}

fn validate_role(role: &str) -> Result<(), AppError> {
    if security::valid_role(role) {
        Ok(())
    } else {
        Err(AppError::bad_request("角色不合法"))
    }
}

fn body_str(body: &Value, key: &str) -> String {
    match body.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

#[derive(Debug, serde::Deserialize)]
struct PageQuery {
    #[serde(default = "default_page")]
    page: i64,
    #[serde(default = "default_page_size")]
    page_size: i64,
}
fn default_page() -> i64 {
    1
}
fn default_page_size() -> i64 {
    20
}

async fn list_users(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<PageQuery>,
) -> Result<Json<Value>, AppError> {
    user.require_perm("user:manage")?;
    // Query(page: int = Query(1, ge=1), page_size: int = Query(20, ge=1, le=200))
    if q.page < 1 {
        return Err(AppError::unprocessable(
            "page: Input should be greater than or equal to 1",
        ));
    }
    if q.page_size < 1 {
        return Err(AppError::unprocessable(
            "page_size: Input should be greater than or equal to 1",
        ));
    }
    if q.page_size > 200 {
        return Err(AppError::unprocessable(
            "page_size: Input should be less than or equal to 200",
        ));
    }
    let page = q.page;
    let page_size = q.page_size;
    let rows = security::list_users(&state).await?;
    let all: Vec<Value> = rows.iter().map(safe_user).collect();
    let total = all.len();
    let start = ((page - 1) * page_size) as usize;
    let items: Vec<Value> = if start >= total {
        vec![]
    } else {
        all[start..(start + page_size as usize).min(total)].to_vec()
    };
    Ok(paginated(items, total, page as usize, page_size as usize))
}

async fn role_options(user: AuthUser) -> Result<Json<Value>, AppError> {
    user.require_perm("user:manage")?;
    let mut roles = Vec::new();
    for k in ROLE_ORDER {
        let mut perms = security::role_permissions(k);
        perms.sort();
        roles.push(json!({"key": k, "label": security::role_label(k), "permissions": perms}));
    }
    let permissions: Vec<Value> = PERMISSIONS
        .iter()
        .map(|k| json!({"key": k, "label": security::permission_label(k)}))
        .collect();
    Ok(success(json!({"roles": roles, "permissions": permissions})))
}

async fn create_user(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, AppError> {
    user.require_perm("user:manage")?;
    let username = body_str(&body, "username").trim().to_string();
    let email = body_str(&body, "email").trim().to_lowercase();
    let password = body_str(&body, "password");
    let role = {
        let r = body_str(&body, "role");
        if r.is_empty() {
            "viewer".to_string()
        } else {
            r
        }
    };
    let display_name = body_str(&body, "display_name").trim().to_string();
    if username.is_empty() || email.is_empty() || password.is_empty() {
        return Err(AppError::bad_request("用户名、邮箱、密码必填"));
    }
    if password.chars().count() < 6 {
        return Err(AppError::bad_request("密码至少 6 位"));
    }
    validate_role(&role)?;
    let created =
        security::create_user(&state, &username, &email, &password, &role, &display_name).await?;
    match created {
        Some(u) => Ok(success(safe_user(&u))),
        None => Err(AppError::Other("创建用户失败".into())),
    }
}

async fn update_user(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(uid): ApiPath<i64>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, AppError> {
    user.require_perm("user:manage")?;
    let Some(target) = security::get_user(&state, uid).await? else {
        return Err(AppError::not_found("用户不存在"));
    };
    let is_builtin = target
        .get("is_builtin")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        != 0;
    let cur_role = target
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("viewer")
        .to_string();
    let mut changes: Vec<(String, String)> = Vec::new();
    if body.get("display_name").is_some() {
        changes.push((
            "display_name".into(),
            body_str(&body, "display_name").trim().to_string(),
        ));
    }
    if body.get("email").is_some() {
        let email = body_str(&body, "email").trim().to_lowercase();
        if email.is_empty() {
            return Err(AppError::bad_request("邮箱不能为空"));
        }
        changes.push(("email".into(), email));
    }
    if body.get("role").is_some() {
        let role = body_str(&body, "role");
        validate_role(&role)?;
        if is_builtin && role != "super_admin" {
            return Err(AppError::bad_request("内置超级管理员不可降权"));
        }
        if cur_role == "super_admin"
            && role != "super_admin"
            && security::active_super_admin_count(&state).await? <= 1
        {
            return Err(AppError::bad_request("至少保留一名启用状态超级管理员"));
        }
        changes.push(("role".into(), role));
    }
    if body.get("status").is_some() {
        let status = body_str(&body, "status");
        if status != "active" && status != "disabled" {
            return Err(AppError::bad_request("状态不合法"));
        }
        if is_builtin && status == "disabled" {
            return Err(AppError::bad_request("内置超级管理员不可停用"));
        }
        if cur_role == "super_admin"
            && status == "disabled"
            && security::active_super_admin_count(&state).await? <= 1
        {
            return Err(AppError::bad_request("至少保留一名启用状态超级管理员"));
        }
        changes.push(("status".into(), status));
    }
    if !changes.is_empty() {
        let refs: Vec<(&str, String)> = changes
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect();
        security::update_user(&state, uid, &refs).await?;
    }
    let updated = security::get_user(&state, uid)
        .await?
        .ok_or_else(|| AppError::not_found("用户不存在"))?;
    Ok(success(safe_user(&updated)))
}

async fn delete_user(
    State(state): State<AppState>,
    admin: AuthUser,
    ApiPath(uid): ApiPath<i64>,
) -> Result<Json<Value>, AppError> {
    admin.require_perm("user:manage")?;
    let Some(target) = security::get_user(&state, uid).await? else {
        return Err(AppError::not_found("用户不存在"));
    };
    if admin.0.id != 0 && admin.0.id == uid {
        return Err(AppError::bad_request("不能删除当前登录的自己"));
    }
    if target
        .get("is_builtin")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        != 0
    {
        return Err(AppError::bad_request("内置超级管理员不可删除"));
    }
    if target.get("role").and_then(Value::as_str) == Some("super_admin")
        && security::active_super_admin_count(&state).await? <= 1
    {
        return Err(AppError::bad_request("至少保留一名启用状态超级管理员"));
    }
    security::delete_user(&state, uid).await?;
    Ok(success_msg(Value::Null, "已删除"))
}

async fn reset_password(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(uid): ApiPath<i64>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, AppError> {
    user.require_perm("user:manage")?;
    if security::get_user(&state, uid).await?.is_none() {
        return Err(AppError::not_found("用户不存在"));
    }
    let password = body_str(&body, "password");
    if password.chars().count() < 6 {
        return Err(AppError::bad_request("密码至少 6 位"));
    }
    security::set_password(&state, uid, &password).await?;
    db::execute(
        &state.db,
        "DELETE FROM auth_session WHERE user_id = ?",
        &[DbVal::int(uid)],
    )
    .await?;
    Ok(success_msg(Value::Null, "密码已重置，该用户需重新登录"))
}
