//! 统一错误类型与错误码：映射为 HTTP 状态码 + 统一响应信封 `{code, message, data: null}`。
//!
//! 兼容约束（与原 Python `app/responses.py` 一致）：
//! - 成功信封 `code = 0`；错误信封 `code = HTTP status`（401/403/404/422/502/503/...），
//!   不新增不可见的状态码，避免破坏既有前端/客户端判断。
//! - 500 未处理异常只回 `服务器内部错误`，内部细节只写日志；显式业务 HTTPException 500
//!   保留原 detail 文本（如玄学「预测失败」）。
//! - 上游 HTTP 错误文本统一使用 [`requests_http_error`] / [`format_reqwest_error`]
//!   生成（状态响应与 Python requests 一致：`{status} {Client|Server} Error: {reason} for url: {url}`；
//!   传输层错误统一归类为 `请求超时` / `连接失败` / `响应解析失败` / `请求失败`）。
use std::fmt::Display;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

/// 统一错误码（错误信封 `code` 与 HTTP status 一致；`Success` 为正常信封 code=0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum ErrorCode {
    Success = 0,
    BadRequest = 400,
    Unauthorized = 401,
    Forbidden = 403,
    NotFound = 404,
    MethodNotAllowed = 405,
    Conflict = 409,
    PayloadTooLarge = 413,
    UnprocessableEntity = 422,
    TooManyRequests = 429,
    InternalError = 500,
    BadGateway = 502,
    ServiceUnavailable = 503,
}

impl ErrorCode {
    pub const fn code(self) -> u16 {
        self as u16
    }

    pub fn from_u16(code: u16) -> Option<Self> {
        Some(match code {
            0 => Self::Success,
            400 => Self::BadRequest,
            401 => Self::Unauthorized,
            403 => Self::Forbidden,
            404 => Self::NotFound,
            405 => Self::MethodNotAllowed,
            409 => Self::Conflict,
            413 => Self::PayloadTooLarge,
            422 => Self::UnprocessableEntity,
            429 => Self::TooManyRequests,
            500 => Self::InternalError,
            502 => Self::BadGateway,
            503 => Self::ServiceUnavailable,
            _ => return None,
        })
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Success => "SUCCESS",
            Self::BadRequest => "BAD_REQUEST",
            Self::Unauthorized => "UNAUTHORIZED",
            Self::Forbidden => "FORBIDDEN",
            Self::NotFound => "NOT_FOUND",
            Self::MethodNotAllowed => "METHOD_NOT_ALLOWED",
            Self::Conflict => "CONFLICT",
            Self::PayloadTooLarge => "PAYLOAD_TOO_LARGE",
            Self::UnprocessableEntity => "UNPROCESSABLE_ENTITY",
            Self::TooManyRequests => "TOO_MANY_REQUESTS",
            Self::InternalError => "INTERNAL_ERROR",
            Self::BadGateway => "BAD_GATEWAY",
            Self::ServiceUnavailable => "SERVICE_UNAVAILABLE",
        }
    }

    pub fn http_status(self) -> StatusCode {
        if matches!(self, Self::Success) {
            return StatusCode::OK;
        }
        StatusCode::from_u16(self.code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

/// 对齐 `requests.Response.raise_for_status()` 的错误文本：
/// `{status} {Client|Server} Error: {reason} for url: {url}`。
pub fn requests_http_error(status: StatusCode, url: &str) -> String {
    let kind = if status.is_client_error() {
        "Client Error"
    } else {
        "Server Error"
    };
    format!(
        "{} {}: {} for url: {}",
        status.as_u16(),
        kind,
        status.canonical_reason().unwrap_or(""),
        url
    )
}

/// 把所有 reqwest 错误统一为稳定的错误文本：
/// - 带 HTTP 状态（`error_for_status` / 5xx）→ 与 Python requests 相同的 `{status} ... for url: {url}`；
/// - 超时 → `请求超时: {url?}`；连接失败 → `连接失败: {url?}`；
/// - 响应体读取/JSON 解码 → `响应解析失败: {url?}`；其余 → `请求失败: {url?}`。
pub fn format_reqwest_error(err: &reqwest::Error) -> String {
    let url = err.url().map(|u| u.as_str().to_string());
    if let (Some(status), Some(u)) = (err.status(), url.as_deref()) {
        return requests_http_error(status, u);
    }
    let label = if err.is_timeout() {
        "请求超时"
    } else if err.is_connect() {
        "连接失败"
    } else if err.is_decode() || err.is_body() {
        "响应解析失败"
    } else {
        "请求失败"
    };
    match url {
        Some(u) if !u.is_empty() => format!("{label}: {u}"),
        _ => label.to_string(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// 业务 HTTP 错误（对应 FastAPI HTTPException）；错误信封 code = status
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
    pub fn with_code(code: ErrorCode, msg: impl Into<String>) -> Self {
        AppError::Http(code.code(), msg.into())
    }
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::BadRequest, msg)
    }
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::Unauthorized, msg)
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::Forbidden, msg)
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::NotFound, msg)
    }
    pub fn method_not_allowed(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::MethodNotAllowed, msg)
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::Conflict, msg)
    }
    pub fn payload_too_large(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::PayloadTooLarge, msg)
    }
    pub fn unprocessable(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::UnprocessableEntity, msg)
    }
    pub fn too_many_requests(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::TooManyRequests, msg)
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::InternalError, msg)
    }
    pub fn bad_gateway(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::BadGateway, msg)
    }
    pub fn service_unavailable(msg: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::ServiceUnavailable, msg)
    }
    /// 数据源未配置/不可用时的统一 503 文案：`{source}数据源不可用`。
    pub fn source_unavailable(source: &str) -> Self {
        Self::service_unavailable(format!("{source}数据源不可用"))
    }
    /// 上游调用失败统一 502：`{prefix}: {detail}`（detail 建议用 [`format_reqwest_error`] 规范化）。
    pub fn upstream(prefix: &str, detail: impl Display) -> Self {
        let detail = detail.to_string();
        if detail.is_empty() {
            Self::bad_gateway(prefix.to_string())
        } else {
            Self::bad_gateway(format!("{prefix}: {detail}"))
        }
    }
    /// reqwest 错误统一 502：`{prefix}: <requests 风格/归类文本>`。
    pub fn upstream_reqwest(prefix: &str, err: &reqwest::Error) -> Self {
        Self::upstream(prefix, format_reqwest_error(err))
    }

    pub fn status(&self) -> u16 {
        match self {
            AppError::Http(code, _) => *code,
            _ => ErrorCode::InternalError.code(),
        }
    }

    pub fn error_code(&self) -> ErrorCode {
        ErrorCode::from_u16(self.status()).unwrap_or(ErrorCode::InternalError)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_table_is_complete_and_named() {
        let cases = [
            (ErrorCode::Success, 0, StatusCode::OK, "SUCCESS"),
            (
                ErrorCode::BadRequest,
                400,
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
            ),
            (
                ErrorCode::Unauthorized,
                401,
                StatusCode::UNAUTHORIZED,
                "UNAUTHORIZED",
            ),
            (
                ErrorCode::Forbidden,
                403,
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
            ),
            (ErrorCode::NotFound, 404, StatusCode::NOT_FOUND, "NOT_FOUND"),
            (
                ErrorCode::MethodNotAllowed,
                405,
                StatusCode::METHOD_NOT_ALLOWED,
                "METHOD_NOT_ALLOWED",
            ),
            (ErrorCode::Conflict, 409, StatusCode::CONFLICT, "CONFLICT"),
            (
                ErrorCode::PayloadTooLarge,
                413,
                StatusCode::PAYLOAD_TOO_LARGE,
                "PAYLOAD_TOO_LARGE",
            ),
            (
                ErrorCode::UnprocessableEntity,
                422,
                StatusCode::UNPROCESSABLE_ENTITY,
                "UNPROCESSABLE_ENTITY",
            ),
            (
                ErrorCode::TooManyRequests,
                429,
                StatusCode::TOO_MANY_REQUESTS,
                "TOO_MANY_REQUESTS",
            ),
            (
                ErrorCode::InternalError,
                500,
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
            ),
            (
                ErrorCode::BadGateway,
                502,
                StatusCode::BAD_GATEWAY,
                "BAD_GATEWAY",
            ),
            (
                ErrorCode::ServiceUnavailable,
                503,
                StatusCode::SERVICE_UNAVAILABLE,
                "SERVICE_UNAVAILABLE",
            ),
        ];
        for (code, n, status, name) in cases {
            assert_eq!(code.code(), n);
            assert_eq!(code.http_status(), status);
            assert_eq!(code.name(), name);
            assert_eq!(ErrorCode::from_u16(n), Some(code));
        }
        assert_eq!(ErrorCode::from_u16(418), None);
    }

    #[test]
    fn app_error_constructors_share_codes_and_text() {
        assert_eq!(AppError::bad_request("x").status(), 400);
        assert_eq!(AppError::unauthorized("x").status(), 401);
        assert_eq!(AppError::forbidden("x").status(), 403);
        assert_eq!(AppError::not_found("x").status(), 404);
        assert_eq!(AppError::method_not_allowed("x").status(), 405);
        assert_eq!(AppError::conflict("x").status(), 409);
        assert_eq!(AppError::payload_too_large("x").status(), 413);
        assert_eq!(AppError::unprocessable("x").status(), 422);
        assert_eq!(AppError::too_many_requests("x").status(), 429);
        assert_eq!(AppError::internal("x").status(), 500);
        assert_eq!(AppError::bad_gateway("x").status(), 502);
        assert_eq!(AppError::service_unavailable("x").status(), 503);
        let e = AppError::source_unavailable("同花顺");
        assert_eq!(e.error_code(), ErrorCode::ServiceUnavailable);
        assert_eq!(e.message(), "同花顺数据源不可用");
        assert_eq!(e.status(), 503);
        let up = AppError::upstream("同花顺异动获取失败", "boom");
        assert_eq!(up.status(), 502);
        assert_eq!(up.message(), "同花顺异动获取失败: boom");
        let up2 = AppError::upstream("同花顺异动获取失败", "");
        assert_eq!(up2.message(), "同花顺异动获取失败");
        assert_eq!(AppError::Other("内部".to_string()).status(), 500);
    }

    #[test]
    fn requests_http_error_text_matches_requests_style() {
        assert_eq!(
            requests_http_error(
                StatusCode::NOT_IMPLEMENTED,
                "https://web.ifzq.gtimg.cn/appstock/app/fqkline/get?param=x"
            ),
            "501 Server Error: Not Implemented for url: https://web.ifzq.gtimg.cn/appstock/app/fqkline/get?param=x"
        );
        assert_eq!(
            requests_http_error(StatusCode::BAD_REQUEST, "https://x/y"),
            "400 Client Error: Bad Request for url: https://x/y"
        );
    }

    #[tokio::test]
    async fn format_reqwest_error_normalizes_status_and_transport_errors() {
        use axum::routing::get;
        use axum::Router;

        let app = Router::new().route(
            "/fail",
            get(|| async { (StatusCode::NOT_IMPLEMENTED, "not implemented") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let url = format!("http://{addr}/fail?x=1");
        let client = reqwest::Client::new();
        let resp = client.get(&url).send().await.unwrap();
        let err = resp.error_for_status().unwrap_err();
        assert_eq!(
            format_reqwest_error(&err),
            format!("501 Server Error: Not Implemented for url: {url}")
        );
        let app_err = AppError::upstream_reqwest("上游失败", &err);
        assert_eq!(app_err.status(), 502);
        assert!(app_err
            .message()
            .contains("501 Server Error: Not Implemented"));
        server.abort();

        // 传输层连接失败归类（不依赖具体 reqwest 版本英文文案）
        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_addr = listener2.local_addr().unwrap();
        drop(listener2);
        let dead_url = format!("http://{dead_addr}/x");
        let err2 = client.get(&dead_url).send().await.unwrap_err();
        let text = format_reqwest_error(&err2);
        assert!(
            text == "连接失败" || text == format!("连接失败: {dead_url}"),
            "{text}"
        );
    }
}
