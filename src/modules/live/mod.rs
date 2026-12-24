//! 盘面动态接口：财联社电报 / 东财盘口异动 / 昨日涨停今日表现（对齐 `app/routers/live.py`）。
pub mod market_live;
pub mod store;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::extract::ApiQuery;
use crate::modules::common::cached_ok;
use crate::modules::watch::market_status;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/live/telegraph", get(telegraph))
        .route("/api/live/changes", get(changes))
        .route("/api/live/yesterday-zt", get(yesterday_zt))
        .route("/api/live/yesterday-zt/stats", get(yesterday_zt_stats))
        .route("/api/live/yesterday-zt/detail", get(yesterday_zt_detail))
        .route("/api/live/ths/changes", get(ths_changes))
        .route("/api/live/ths/popularity", get(ths_popularity))
}

#[derive(Debug, Deserialize)]
struct TelegraphQuery {
    #[serde(default = "important")]
    category: String,
    #[serde(default)]
    before: Option<String>,
    #[serde(default = "pages_default")]
    pages: String,
}
fn important() -> String {
    "important".into()
}
fn pages_default() -> String {
    3.to_string()
}

#[derive(Debug, Deserialize)]
struct ChangesQuery {
    #[serde(default = "change_type_default", rename = "type")]
    change_type: String,
    #[serde(default = "true_default")]
    filter_st: Option<String>,
    #[serde(default = "limit_200")]
    limit: String,
}
fn change_type_default() -> String {
    "8201".into()
}
fn true_default() -> Option<String> {
    None
}
fn limit_200() -> String {
    200.to_string()
}

#[derive(Debug, Deserialize)]
struct DateQuery {
    #[serde(default)]
    date: Option<String>,
}
#[derive(Debug, Deserialize)]
struct DaysQuery {
    #[serde(default = "days_60")]
    days: String,
}
fn days_60() -> String {
    60.to_string()
}
#[derive(Debug, Deserialize)]
struct RequiredDateQuery {
    #[serde(default)]
    date: Option<String>,
}
#[derive(Debug, Deserialize)]
struct LimitQuery {
    #[serde(default = "limit_50")]
    limit: String,
}
fn limit_50() -> String {
    50.to_string()
}
#[derive(Debug, Deserialize)]
struct Limit100Query {
    #[serde(default = "limit_100")]
    limit: String,
}
fn limit_100() -> String {
    100.to_string()
}

fn parse_int(s: &str, field: &str, lo: i64, hi: i64) -> Result<i64, AppError> {
    crate::extract::pydantic_int_range(field, s, lo, hi)
}

fn check_date(s: &str) -> Result<(), AppError> {
    if s.len() == 8 && s.chars().all(|c| c.is_ascii_digit()) {
        Ok(())
    } else {
        Err(crate::extract::pydantic_pattern("date", r"^\d{8}$"))
    }
}

async fn telegraph(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<TelegraphQuery>,
) -> AppResult<Json<Value>> {
    if !matches!(q.category.as_str(), "all" | "important" | "company") {
        return Err(crate::extract::pydantic_pattern(
            "category",
            "^(all|important|company)$",
        ));
    }
    let pages = parse_int(&q.pages, "pages", 1, 6)?;
    let kwargs = json!({"category": q.category, "before": q.before, "pages": pages});
    cached_ok(&state, "api:live", "telegraph", kwargs, 30, || async {
        let mut data =
            market_live::fetch_telegraph(&state, &q.category, q.before.as_deref(), pages)
                .await
                .map_err(|e| AppError::bad_gateway(format!("财联社电报获取失败: {e}")))?;
        data["n"] = json!(market_status());
        Ok(data)
    })
    .await
}

async fn changes(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<ChangesQuery>,
) -> AppResult<Json<Value>> {
    if market_live::change_type_name(&q.change_type).is_none() {
        return Err(AppError::unprocessable(format!(
            "不支持的异动类型: {}",
            q.change_type
        )));
    }
    // filter_st: bool = Query(True)：非法布尔值 422（不能静默回退默认值）
    let filter_st =
        crate::extract::pydantic_bool_opt("filter_st", q.filter_st.as_deref())?.unwrap_or(true);
    let limit = parse_int(&q.limit, "limit", 1, 2000)?;
    let kwargs = json!({"change_type": q.change_type, "filter_st": filter_st, "limit": limit});
    cached_ok(&state, "api:live", "changes", kwargs, 15, || async {
        let mut data = market_live::fetch_changes(&state, &q.change_type, filter_st, limit)
            .await
            .map_err(|e| AppError::bad_gateway(format!("东财盘口异动获取失败: {e}")))?;
        data["n"] = json!(market_status());
        Ok(data)
    })
    .await
}

async fn yesterday_zt(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<DateQuery>,
) -> AppResult<Json<Value>> {
    if let Some(d) = q.date.as_deref() {
        check_date(d)?;
    }
    let date = q.date;
    let kwargs = json!({"date": date});
    cached_ok(&state, "api:live", "yesterday_zt", kwargs, 60, || async {
        let mut data = market_live::fetch_yesterday_zt(&state, date.as_deref())
            .await
            .map_err(|e| AppError::bad_gateway(format!("东财昨日涨停表现获取失败: {e}")))?;
        data["n"] = json!(market_status());
        Ok(data)
    })
    .await
}

async fn yesterday_zt_stats(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<DaysQuery>,
) -> AppResult<Json<Value>> {
    let days = parse_int(&q.days, "days", 3, 500)?;
    cached_ok(
        &state,
        "api:live",
        "yesterday_zt_stats",
        json!({"days": days}),
        600,
        || async {
            let series = store::yesterday_zt_perf_stats(&state, days).await?;
            Ok(json!({"series": series}))
        },
    )
    .await
}

async fn yesterday_zt_detail(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<RequiredDateQuery>,
) -> AppResult<Json<Value>> {
    let date = q
        .date
        .ok_or_else(|| crate::extract::pydantic_required("date"))?;
    check_date(&date)?;
    cached_ok(
        &state,
        "api:live",
        "yesterday_zt_detail",
        json!({"date": date}),
        300,
        || async {
            let items = store::get_yesterday_zt_perf(&state, &date).await?;
            Ok(json!({"date": date, "items": items}))
        },
    )
    .await
}

/// 同花顺盘口异动：Rust 侧无 thsdk（见 NEEDS_CONFIRMATION Q-002），按源「thsdk 不可用」路径返回 503。
async fn ths_changes(
    State(_state): State<AppState>,
    ApiQuery(q): ApiQuery<LimitQuery>,
) -> AppResult<Json<Value>> {
    parse_int(&q.limit, "limit", 1, 200)?;
    Err(AppError::Http(503, "同花顺数据源不可用".into()))
}

/// 同花顺人气榜：同上，无 thsdk 时返回 503。
async fn ths_popularity(
    State(_state): State<AppState>,
    ApiQuery(q): ApiQuery<Limit100Query>,
) -> AppResult<Json<Value>> {
    parse_int(&q.limit, "limit", 1, 200)?;
    Err(AppError::Http(503, "同花顺数据源不可用".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_validation() {
        assert_eq!(parse_int("3", "pages", 1, 6).unwrap(), 3);
        assert!(parse_int("0", "pages", 1, 6).is_err());
        assert!(parse_int("abc", "pages", 1, 6).is_err());
        assert!(parse_int("7", "pages", 1, 6).is_err());
    }

    #[test]
    fn date_validation() {
        assert!(check_date("20261224").is_ok());
        assert!(check_date("2026-12-24").is_err());
        assert!(check_date("2026122").is_err());
    }
}
