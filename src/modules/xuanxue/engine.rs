//! 五行引擎（对齐 `app/xuanxue/engine.py`）：涨停池行业 × 行业五行 × 日建除/月令旺相 → 当日盘局。
use std::collections::HashMap;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::extract::{ApiPath, ApiQuery};
use crate::response::success;
use crate::state::AppState;
use crate::store;

use super::daily;
use super::industry_wx;

pub const WX_SET: [&str; 5] = ["金", "木", "水", "火", "土"];

/// Python `round(x, digits)`：对二进制浮点的精确十进制值做 ties-to-even
/// （不能用 `(x * 10^d).round() / 10^d`，在 .5 边界会与源不一致）。
fn round_to(x: f64, digits: i32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let d = digits.max(0) as usize;
    format!("{x:.d$}").parse::<f64>().unwrap_or(x)
}

/// 当日五行盘局（引擎/API/前端唯一口径）。
pub async fn daily_signal(
    state: &AppState,
    date: &str,
    limit_up_rows: &[RowMap],
) -> AppResult<Value> {
    let d = crate::time::parse_ymd(date)
        .ok_or_else(|| AppError::bad_request("date 须为 8 位日期 YYYYMMDD"))?;
    let cal = daily::daily(d)
        .ok_or_else(|| AppError::bad_request("日期超出农历数据范围（1900~2100）"))?;

    let mut wx_count: HashMap<&str, i64> = HashMap::new();
    for r in limit_up_rows {
        let industry = r.get("industry").and_then(Value::as_str).unwrap_or("");
        if let Some(wx) = industry_wx(industry) {
            *wx_count.entry(wx).or_insert(0) += 1;
        }
    }
    let total_zt: i64 = wx_count.values().sum();

    let mut ratio: HashMap<&str, Value> = HashMap::new();
    for wx in WX_SET {
        let v = if total_zt > 0 {
            Value::from(round_to(
                *wx_count.get(wx).unwrap_or(&0) as f64 / total_zt as f64,
                3,
            ))
        } else {
            Value::Null
        };
        ratio.insert(wx, v);
    }

    let attack: Vec<String> = cal
        .get("attack_wx")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let avoid: Vec<String> = cal
        .get("avoid_wx")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let attack_pool: i64 = attack
        .iter()
        .map(|w| wx_count.get(w.as_str()).copied().unwrap_or(0))
        .sum();
    let attack_pct = if total_zt > 0 {
        Value::from(round_to(attack_pool as f64 / total_zt as f64, 3))
    } else {
        Value::Null
    };

    let mut cap = cal
        .get("jianchu_cap")
        .and_then(Value::as_f64)
        .unwrap_or(0.8);
    let holiday_days = store::holiday_length_within(&state.db, 2, date).await?;
    let holiday_soon = holiday_days > 0;
    if holiday_soon {
        let limit = if holiday_days >= 7 {
            1.0 / 3.0
        } else if holiday_days >= 4 {
            0.4
        } else {
            0.5
        };
        cap = cap.min(limit);
    }

    // 当日「五行倾向」：涨停池占比超过均值 1/5 的五行，按占比降序
    let mut strong: Vec<(&str, f64)> = WX_SET
        .iter()
        .filter_map(|w| {
            let v = ratio.get(w).and_then(Value::as_f64).unwrap_or(0.0);
            if v > 0.2 {
                Some((*w, v))
            } else {
                None
            }
        })
        .collect();
    strong.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let wx_count_obj: serde_json::Map<String, Value> = wx_count
        .iter()
        .map(|(k, v)| ((*k).to_string(), json!(v)))
        .collect();
    let wx_ratio_obj: serde_json::Map<String, Value> = ratio
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect();

    Ok(json!({
        "date": date,
        "day_ganzhi": cal.get("day_ganzhi").cloned().unwrap_or(Value::Null),
        "day_wx": cal.get("day_wx").cloned().unwrap_or(Value::Null),
        "month_ling_wx": cal.get("month_ling_wx").cloned().unwrap_or(Value::Null),
        "wx_count": wx_count_obj,
        "wx_ratio": wx_ratio_obj,
        "zt_total": total_zt,
        "attack_wx": attack,
        "avoid_wx": avoid,
        "attack_pct": attack_pct,
        "strong_wx": strong.into_iter().map(|(w, _)| w).collect::<Vec<_>>(),
        "jianchu": cal.get("jianchu").cloned().unwrap_or(Value::Null),
        "jianchu_grade": cal.get("jianchu_grade").cloned().unwrap_or(Value::Null),
        "jianchu_cap": cap,
        "holiday_soon": holiday_soon,
        "holiday_days": holiday_days,
        "day_nayin": cal.get("day_nayin").cloned().unwrap_or(Value::Null),
        "day_nayin_wx": cal.get("day_nayin_wx").cloned().unwrap_or(Value::Null),
    }))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/xuanxue/daily", get(daily_route))
        .route("/api/xuanxue/daily/{date}", get(daily_date_route))
        .route("/api/xuanxue/backtest", get(backtest))
}

#[derive(Debug, Deserialize, Default)]
struct BacktestQuery {
    #[serde(default = "days_60")]
    days: i64,
    #[serde(default)]
    end: String,
}
fn days_60() -> i64 {
    60
}

fn wx_counter_of(pool: &[RowMap]) -> serde_json::Map<String, Value> {
    let mut c: HashMap<&str, i64> = HashMap::new();
    for r in pool {
        if let Some(w) = industry_wx(r.get("industry").and_then(Value::as_str).unwrap_or("")) {
            *c.entry(w).or_insert(0) += 1;
        }
    }
    WX_SET
        .iter()
        .map(|k| ((*k).to_string(), json!(c.get(k).copied().unwrap_or(0))))
        .collect()
}

/// 历史回测：逐交易日算宜攻/宜避五行的涨停占比。
async fn backtest(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<BacktestQuery>,
) -> AppResult<Json<Value>> {
    if q.days < 1 {
        return Err(AppError::unprocessable(
            "days: Input should be greater than or equal to 1",
        ));
    }
    if q.days > 250 {
        return Err(AppError::unprocessable(
            "days: Input should be less than or equal to 250",
        ));
    }
    let dates = crate::store::trading_dates(&state.db).await?;
    if dates.is_empty() {
        return Err(AppError::not_found("无交易日数据"));
    }
    let end = if q.end.is_empty() {
        dates.last().cloned().unwrap_or_default()
    } else {
        q.end.clone()
    };
    let mut window: Vec<String> = dates
        .iter()
        .filter(|d| d.as_str() <= end.as_str())
        .cloned()
        .collect();
    if window.is_empty() {
        return Err(AppError::not_found("无交易日数据"));
    }
    let take = q.days.min(window.len() as i64) as usize;
    window = window[window.len() - take..].to_vec();
    let start = window[0].clone();
    let pool = crate::store::get_pool(&state.db, "limit_up", &start, &end).await?;
    let mut by_date: HashMap<String, Vec<RowMap>> = HashMap::new();
    for r in pool {
        if let Some(d) = r.get("date").and_then(Value::as_str) {
            by_date.entry(d.to_string()).or_default().push(r);
        }
    }
    let mut rows: Vec<Value> = Vec::new();
    for d in &window {
        let day_pool = by_date.get(d).cloned().unwrap_or_default();
        let c = wx_counter_of(&day_pool);
        let sig = daily_signal(&state, d, &day_pool).await?;
        rows.push(json!({
            "date": d,
            "ganzhi": sig.get("day_ganzhi").cloned().unwrap_or(Value::Null),
            "wx": sig.get("day_wx").cloned().unwrap_or(Value::Null),
            "jianchu": sig.get("jianchu").cloned().unwrap_or(Value::Null),
            "jc_grade": sig.get("jianchu_grade").cloned().unwrap_or(Value::Null),
            "zt_total": day_pool.len(),
            "attack": sig.get("attack_wx").cloned().unwrap_or(Value::Null),
            "avoid": sig.get("avoid_wx").cloned().unwrap_or(Value::Null),
            "attack_pct": sig.get("attack_pct").cloned().unwrap_or(Value::Null),
            "wx_count": c,
        }));
    }
    Ok(success(json!({"start": start, "end": end, "rows": rows})))
}

#[derive(Debug, Deserialize, Default)]
struct DailyQuery {
    #[serde(default)]
    date: Option<String>,
}

async fn daily_impl(state: &AppState, date: &str) -> AppResult<Json<Value>> {
    let pool = crate::store::get_pool(&state.db, "limit_up", date, date)
        .await
        .map_err(|e| AppError::bad_gateway(format!("涨停池读取失败: {}", e.message())))?;
    if pool.is_empty() {
        return Err(AppError::not_found(format!("{date} 无涨停池数据")));
    }
    let out = daily_signal(state, date, &pool).await?;
    Ok(success(out))
}

async fn daily_route(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<DailyQuery>,
) -> AppResult<Json<Value>> {
    let date = q
        .date
        .ok_or_else(|| AppError::unprocessable("date: Field required"))?;
    if date.len() != 8 || !date.chars().all(|c| c.is_ascii_digit()) {
        return Err(AppError::unprocessable(
            r"date: String should match pattern '^\d{8}$'",
        ));
    }
    daily_impl(&state, &date).await
}

async fn daily_date_route(
    State(state): State<AppState>,
    ApiPath(date): ApiPath<String>,
) -> AppResult<Json<Value>> {
    daily_impl(&state, &date).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wx_set_matches_source() {
        assert_eq!(WX_SET, ["金", "木", "水", "火", "土"]);
    }
}
