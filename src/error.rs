//! 统一错误类型：映射为 HTTP 状态码 + 统一响应信封 `{code, message, data: null}`。
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// 业务 HTTP 错误（对应 FastAPI HTTPException）
    #[error("{1}")]
    Http(u16, String),
    #[error("数据库错误: {0}")]
    Db(#[from] sqlx::Error),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("网络请求错误: {0}")]
    HttpReq(#[from] reqwest::Error),
    #[error("{0}")]
    Other(String),
}

impl AppError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        AppError::Http(400, msg.into())
    }
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        AppError::Http(401, msg.into())
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        AppError::Http(403, msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        AppError::Http(404, msg.into())
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        AppError::Http(409, msg.into())
    }
    pub fn unprocessable(msg: impl Into<String>) -> Self {
        AppError::Http(422, msg.into())
    }
    pub fn bad_gateway(msg: impl Into<String>) -> Self {
        AppError::Http(502, msg.into())
    }

    pub fn status(&self) -> u16 {
        match self {
            AppError::Http(code, _) => *code,
            _ => 500,
        }
    }

    pub fn message(&self) -> String {
        match self {
            AppError::Http(_, msg) => msg.clone(),
            other => other.to_string(),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();
        let message = match &self {
            AppError::Http(_, msg) => msg.clone(),
            // 500 不回内部细节给客户端（与原 responses.exception_handler 一致）
            _ => {
                tracing::error!("未处理异常: {self:?}");
                "服务器内部错误".to_string()
            }
        };
        let status_code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = Json(json!({
            "code": status,
            "message": message,
            "data": null,
        }));
        (status_code, body).into_response()
    }
}

pub type AppResult<T = Json<serde_json::Value>> = Result<T, AppError>;
