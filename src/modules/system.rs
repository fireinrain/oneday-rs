//! 系统级接口：health / trading-day / trade-calendar（对齐 `app/main.py`）。
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use chrono::Datelike;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::AppError;
use crate::extract::ApiQuery;
use crate::modules::common::cached_ok;
use crate::state::AppState;
use crate::store;
use crate::time;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/ready", get(ready))
        .route("/api/trading-day", get(trading_day))
        .route("/api/trade-calendar", get(trade_calendar))
        .route("/api/docs", get(docs))
        .route("/api/openapi.json", get(openapi_json))
}

/// FastAPI 默认 Swagger UI 页面（内容与源 /api/docs 实测输出一致）。
const SWAGGER_HTML: &str = include_str!("swagger_ui.html");
/// OpenAPI 3.1 规范 JSON（由源 `app.openapi()` 导出，见 migration/audit/openapi.json）。
const OPENAPI_JSON: &str = include_str!("../../migration/audit/openapi.json");

async fn docs() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
        SWAGGER_HTML,
    )
}

async fn openapi_json() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        OPENAPI_JSON,
    )
}

/// 未匹配 `/api/*` 路径的 404 兜底（不经过全站登录门禁，与 FastAPI 路由未命中直接 404 一致）。
pub async fn api_not_found() -> impl IntoResponse {
    let body = Json(json!({"code": 404, "message": "Not Found", "data": null}));
    (StatusCode::NOT_FOUND, body)
}

/// 拉取某年交易日并落库（缺失年份兜底）。
///
/// 对齐源 `fetcher._fetch_and_save_calendar_year`：新浪 `klc_td_sh.txt` + 自定义编码解码。
pub async fn ensure_calendar_year(state: &AppState, year: i32) -> Result<(), AppError> {
    if store::calendar_year_exists(&state.db, year).await? {
        return Ok(());
    }
    crate::calendar::fetch_and_save_calendar_year(state, year).await
}

async fn health(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    cached_ok(&state, "api:main", "health", json!({}), 30, || async {
        let dates = store::trading_dates(&state.db).await?;
        Ok(json!({"status": "ok", "pool_dates": dates.len()}))
    })
    .await
}

/// 就绪检查：数据库可连接返回 `{status:"ready"}`，否则 503（对齐源 `/api/ready`）。
async fn ready(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    match crate::db::fetch_scalar_i64(&state.db, "SELECT 1", &[]).await {
        Ok(_) => Ok(crate::response::success(json!({"status": "ready"}))),
        Err(_) => Err(AppError::service_unavailable("数据库不可用")),
    }
}

#[derive(Debug, Deserialize, Default)]
struct TradingDayQ {
    #[serde(default)]
    date_: String,
}

async fn trading_day(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<TradingDayQ>,
) -> Result<Json<Value>, AppError> {
    // 源参数名只有 `date_`（不是 `date`）；缓存 key 用原始入参（缺省为空串）
    let raw_date = q.date_;
    let d = if raw_date.is_empty() {
        time::today_ymd()
    } else {
        raw_date.clone()
    };
    cached_ok(
        &state,
        "api:main",
        "trading_day",
        json!({"date_": raw_date}),
        3600,
        || async {
            let year: i32 = d.get(0..4).and_then(|s| s.parse().ok()).unwrap_or(0);
            let _ = ensure_calendar_year(&state, year).await;
            let mut result = store::is_trading_day(&state.db, &d).await?;
            if result.is_none() {
                result = time::parse_ymd(&d).map(|dt| dt.weekday().num_days_from_monday() < 5);
            }
            Ok(json!({"date": d, "is_trading_day": result}))
        },
    )
    .await
}

#[derive(Debug, Deserialize, Default)]
struct CalendarQ {
    #[serde(default)]
    year: i32,
}

async fn trade_calendar(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<CalendarQ>,
) -> Result<Json<Value>, AppError> {
    let year = if q.year <= 0 {
        time::now_cn().year()
    } else {
        q.year
    };
    cached_ok(
        &state,
        "api:main",
        "trade_calendar",
        json!({"year": year}),
        86400,
        || async {
            let _ = ensure_calendar_year(&state, year).await;
            let dates = store::get_calendar_year(&state.db, year).await?;
            let count = dates.len();
            Ok(json!({"year": year, "trading_days": dates, "count": count}))
        },
    )
    .await
}
