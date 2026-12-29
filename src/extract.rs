//! 自定义 Axum 提取器：把 Query/Json/Path 的解析失败统一转为
//! `422 {code:422,message,data:null}`，对齐 FastAPI 的参数校验错误信封。
use axum::extract::{FromRequest, FromRequestParts, Json, Path, Query, Request};
use axum::http::request::Parts;
use axum::http::StatusCode;
use serde::de::DeserializeOwned;

use crate::error::AppError;

fn pydantic_int_parse_error(field: &str) -> String {
    format!("{field}: Input should be a valid integer, unable to parse string as an integer")
}

/// 把 serde/serde_urlencoded 的解析错误尽量翻译成 FastAPI/Pydantic v2 的文案。
/// 无法识别的错误保留原文（避免丢失诊断信息）。
pub fn translate_serde_error(text: &str) -> String {
    // 去前缀："Failed to deserialize query string: ..." / "Failed to deserialize the JSON body into the target type: ..."
    let body = match text.split_once(": ") {
        Some((head, rest))
            if head.starts_with("Failed to deserialize") || head.starts_with("Invalid URL") =>
        {
            rest
        }
        _ => text,
    };
    // missing field `x`
    if let Some(rest) = body.strip_prefix("missing field `") {
        if let Some(field) = rest.split('`').next() {
            return format!("{field}: Field required");
        }
    }
    // 字段级错误 "field: detail"
    if let Some((field, detail)) = body.split_once(": ") {
        let f = field.trim();
        if !f.is_empty() && !f.contains(' ') {
            let low = detail.to_ascii_lowercase();
            if detail.contains("invalid digit found in string")
                || detail.contains("cannot parse integer from empty string")
                || detail.contains("number too large to fit in target type")
                || detail.contains("number too small to fit in target type")
            {
                return pydantic_int_parse_error(f);
            }
            if low.contains("provided string was not")
                && (low.contains("true") || low.contains("false"))
            {
                return format!("{f}: Input should be a valid boolean, unable to interpret input");
            }
        }
    }
    // 纯 body 类型错误（无字段名）仍保留原文
    text.to_string()
}

/// 根据路径推断失败的路径参数名（对齐 FastAPI 校验消息中的 loc 字段）。
fn guess_path_field(path: &str) -> &'static str {
    fn is_digits(s: &str) -> bool {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '-')
    }
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    for i in 1..segs.len() {
        let seg = segs[i];
        if is_digits(seg) {
            continue;
        }
        // 静态资源名（不是参数段）跳过
        if matches!(seg, "groups" | "items" | "quote" | "alerts") {
            continue;
        }
        let prev = segs[i - 1];
        let field = match prev {
            "groups" => "gid",
            "items" => "wid",
            "pool" if segs.first() == Some(&"api") && segs.get(1) == Some(&"track") => "tid",
            "watchlist" => "wid",
            "users" => "uid",
            "portfolio" => "pid",
            "game" => "sid",
            "favorites" => "fid",
            "subscriptions" => "sid",
            "runs" => "rid",
            _ => continue,
        };
        return field;
    }
    "path"
}

/// Query 提取器（失败 → 422）
pub struct ApiQuery<T>(pub T);

impl<T, S> FromRequestParts<S> for ApiQuery<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(v)) => Ok(ApiQuery(v)),
            Err(e) => Err(AppError::unprocessable(translate_serde_error(
                &e.body_text(),
            ))),
        }
    }
}

/// JSON Body 提取器（失败 → 422，缺 Content-Type 也按 JSON 解析失败处理）
pub struct ApiJson<T>(pub T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(ApiJson(v)),
            Err(e) => Err(AppError::unprocessable(translate_serde_error(
                &e.body_text(),
            ))),
        }
    }
}

/// 路径参数提取器（失败 → 422）
pub struct ApiPath<T>(pub T);

impl<T, S> FromRequestParts<S> for ApiPath<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(v)) => Ok(ApiPath(v)),
            Err(e) => {
                let text = e.body_text();
                if text.contains("Cannot parse") {
                    let field = guess_path_field(parts.uri.path());
                    return Err(AppError::unprocessable(format!(
                        "{field}: Input should be a valid integer, unable to parse string as an integer"
                    )));
                }
                Err(AppError::unprocessable(translate_serde_error(&text)))
            }
        }
    }
}

/// Pydantic v2 风格的整数解析错误文案（对齐 FastAPI Query/Path 校验消息）。
pub fn pydantic_int(field: &str, raw: &str) -> Result<i64, AppError> {
    raw.trim().parse::<i64>().map_err(|_| {
        AppError::unprocessable(format!(
            "{field}: Input should be a valid integer, unable to parse string as an integer"
        ))
    })
}

/// Pydantic v2 风格的整数区间校验（`ge`/`le` 文案）。
pub fn pydantic_int_range(field: &str, raw: &str, min: i64, max: i64) -> Result<i64, AppError> {
    let v = pydantic_int(field, raw)?;
    if v < min {
        return Err(AppError::unprocessable(format!(
            "{field}: Input should be greater than or equal to {min}"
        )));
    }
    if v > max {
        return Err(AppError::unprocessable(format!(
            "{field}: Input should be less than or equal to {max}"
        )));
    }
    Ok(v)
}

/// Pydantic `Field required` 文案。
pub fn pydantic_required(field: &str) -> AppError {
    AppError::unprocessable(format!("{field}: Field required"))
}

/// Pydantic bool 解析失败文案。
pub fn pydantic_bool(field: &str) -> AppError {
    AppError::unprocessable(format!(
        "{field}: Input should be a valid boolean, unable to interpret input"
    ))
}

/// Pydantic 字符串 pattern 校验失败文案。
pub fn pydantic_pattern(field: &str, pattern: &str) -> AppError {
    AppError::unprocessable(format!("{field}: String should match pattern '{pattern}'"))
}

/// 严格解析可选布尔查询参数（`None` 表示未提供；非法字符串 → 422）。
pub fn pydantic_bool_opt(field: &str, raw: Option<&str>) -> Result<Option<bool>, AppError> {
    match raw {
        None => Ok(None),
        Some(s) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "on" | "t" | "true" | "y" | "yes" => Ok(Some(true)),
            "0" | "off" | "f" | "false" | "n" | "no" => Ok(Some(false)),
            _ => Err(pydantic_bool(field)),
        },
    }
}

/// 宽松解析查询参数中的布尔值（对齐 Pydantic/FastAPI 对 `true/false/1/0/on/off/yes/no` 的接受）。
/// 解析失败时返回 `default`；如需严格 422 校验，请在 DTO 中用自定义反序列化。
pub fn flex_bool(raw: Option<&str>, default: bool) -> bool {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("1") | Some("true") | Some("yes") | Some("on") | Some("y") | Some("t") => true,
        Some("0") | Some("false") | Some("no") | Some("off") | Some("n") | Some("f") => false,
        _ => default,
    }
}

/// 宽松解析可选布尔值：空字符串/解析失败 → None。
pub fn flex_opt_bool(raw: Option<&str>) -> Option<bool> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("1") | Some("true") | Some("yes") | Some("on") | Some("y") | Some("t") => Some(true),
        Some("0") | Some("false") | Some("no") | Some("off") | Some("n") | Some("f") => Some(false),
        _ => None,
    }
}

/// 查询参数可选整数解析（空/非法 → None）
pub fn opt_i64(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|s| s.trim().parse::<i64>().ok())
}

/// 查询参数可选浮点解析（空/非法 → None）
pub fn opt_f64(raw: Option<&str>) -> Option<f64> {
    raw.and_then(|s| s.trim().parse::<f64>().ok())
}

/// 查询参数整数解析，带默认值（对齐 FastAPI 对空串/非法的处理差异：非法值应返回 422，
/// 因此仅在缺省时用默认值；如需严格校验请用 `Result` 字段类型）。
pub fn int_or(raw: Option<&str>, default: i64) -> i64 {
    raw.and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

/// Python truthiness（`bool(v)`）的近似：None/False/0/空串/空数组/空对象为 false。
pub fn py_truthy(v: Option<&serde_json::Value>) -> bool {
    use serde_json::Value;
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// 可选提取兼容：把 422 的文本简化（留作工具函数）
#[allow(dead_code)]
pub fn unprocessable_text(status: StatusCode, msg: &str) -> AppError {
    AppError::Http(status.as_u16(), msg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_field_names_cover_wencai_integer_params() {
        assert_eq!(guess_path_field("/api/wencai/favorites/abc"), "fid");
        assert_eq!(guess_path_field("/api/wencai/subscriptions/abc"), "sid");
        assert_eq!(
            guess_path_field("/api/wencai/subscriptions/abc/runs/x"),
            "sid"
        );
        assert_eq!(
            guess_path_field("/api/wencai/subscriptions/1/runs/abc"),
            "rid"
        );
        assert_eq!(guess_path_field("/api/watchlist/abc"), "wid");
        assert_eq!(guess_path_field("/api/portfolio/abc"), "pid");
    }
}
