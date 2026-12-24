//! 统一响应信封：`{ "code": 0, "message": "ok", "data": <payload> }`
use axum::Json;
use serde_json::{json, Value};

pub fn success(data: impl Into<Value>) -> Json<Value> {
    Json(json!({ "code": 0, "message": "ok", "data": data.into() }))
}

pub fn success_msg(data: impl Into<Value>, message: impl Into<String>) -> Json<Value> {
    Json(json!({ "code": 0, "message": message.into(), "data": data.into() }))
}

/// 分页信封：data = { items, pagination: {page, page_size, total, pages} }
pub fn paginated(items: Vec<Value>, total: usize, page: usize, page_size: usize) -> Json<Value> {
    let pages = if page_size == 0 {
        1
    } else {
        total.div_ceil(page_size).max(1)
    };
    success(json!({
        "items": items,
        "pagination": {
            "page": page,
            "page_size": page_size,
            "total": total,
            "pages": pages,
        }
    }))
}

/// `/api/health/live` 等运维接口返回的简单 JSON（非业务信封）
pub fn json_value(data: Value) -> Json<Value> {
    Json(data)
}

/// 对值做一次 JSON 往返，用于将结构体转换为 Value（失败时返回 Value::Null）
pub fn to_val<T: serde::Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}
