//! 可转债观察：基于 cb_volume_pool 的最近 15 交易日「显著放量」滚动观察。
use std::collections::HashMap;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::{AppError, AppResult};
use crate::extract::ApiQuery;
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;

use super::cached_ok;
use super::cb_fetcher;

const WINDOW: i64 = 15;
const RECENT_SLOTS: usize = 8;
const SLOT_LABELS: [&str; 9] = [
    "今日曾放量",
    "昨日曾放量",
    "前天曾放量",
    "大前天曾放量",
    "4天前曾放量",
    "5天前曾放量",
    "6天前曾放量",
    "7天前曾放量",
    "更早(8-15日)曾放量",
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/cb-volume/pool", get(pool))
        .route("/api/cb-volume/backfill", post(backfill))
}

#[derive(Debug, Deserialize, Default)]
struct BackfillQuery {
    #[serde(default)]
    force: Option<String>,
    #[serde(default)]
    days: Option<String>,
}

fn empty_payload() -> Value {
    json!({
        "items": [],
        "slots": (0..SLOT_LABELS.len()).map(|i| json!({"slot": i, "label": SLOT_LABELS[i], "count": 0})).collect::<Vec<_>>(),
        "as_of": null,
        "trading_days": [],
    })
}

async fn pool(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    cached_ok(&state, "api:cb_volume", "pool", json!({}), 300, || async {
        build_pool(&state).await
    })
    .await
}

async fn backfill(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<BackfillQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let force = crate::extract::pydantic_bool_opt("force", q.force.as_deref())?.unwrap_or(false);
    let days = match q.days.as_deref() {
        None => 45,
        Some(raw) => crate::extract::pydantic_int("days", raw)?,
    }
    .clamp(10, 90);
    match cb_fetcher::backfill(&state, days, force, false).await {
        Ok(r) => {
            state.cache.invalidate_prefix("api:cb_volume").await;
            Ok(success(r))
        }
        // 上游全空是「没扫到」而不是「服务器坏了」：给前端可读的 502 原因。
        Err(AppError::Other(msg)) => Err(AppError::bad_gateway(msg)),
        Err(e) => Err(e),
    }
}

/// 构建观察池（供路由与测试复用）。
pub async fn build_pool(state: &AppState) -> AppResult<Value> {
    if !exists(state).await? {
        if cb_fetcher::backfill(state, 45, false, true).await.is_err() {
            return Ok(empty_payload());
        }
        if !exists(state).await? {
            return Ok(empty_payload());
        }
    }
    let today = crate::time::today_ymd();
    let mut days = crate::store::recent_trading_days(&state.db, &today, WINDOW).await?;
    if days.is_empty() {
        days = dates(state, WINDOW).await?;
    }
    if days.is_empty() {
        return Ok(empty_payload());
    }
    let day_index: HashMap<&str, usize> = days
        .iter()
        .enumerate()
        .map(|(i, d)| (d.as_str(), i))
        .collect();
    let start = days.last().cloned().unwrap_or_default();
    let end = days.first().cloned().unwrap_or_default();
    let rows = rows(state, &start, &end).await?;

    let mut latest: HashMap<String, RowMap> = HashMap::new();
    let mut times: HashMap<String, i64> = HashMap::new();
    for r in rows {
        let code = r
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if code.is_empty() {
            continue;
        }
        *times.entry(code.clone()).or_insert(0) += 1;
        let cur_date = r.get("date").and_then(Value::as_str).unwrap_or("");
        let replace = latest
            .get(&code)
            .map(|prev| cur_date > prev.get("date").and_then(Value::as_str).unwrap_or(""))
            .unwrap_or(true);
        if replace {
            latest.insert(code, r);
        }
    }

    let mut items: Vec<Value> = Vec::new();
    for (code, r) in &latest {
        let vol_date = r.get("date").and_then(Value::as_str).unwrap_or("");
        let idx = day_index.get(vol_date).copied();
        let slot = match idx {
            Some(i) if i < RECENT_SLOTS => i,
            _ => RECENT_SLOTS,
        };
        let g = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
        items.push(json!({
            "code": code,
            "name": r.get("name").and_then(Value::as_str).unwrap_or(""),
            "market": g("market"),
            "slot": slot,
            "slot_label": SLOT_LABELS[slot],
            "vol_date": vol_date,
            "days_ago": idx,
            "times": times.get(code).copied().unwrap_or(1),
            "price": g("price"),
            "pct": g("pct"),
            "amount": g("amount"),
            "ratio": g("ratio"),
            "stock_code": r.get("stock_code").and_then(Value::as_str).unwrap_or(""),
            "stock_name": r.get("stock_name").and_then(Value::as_str).unwrap_or(""),
            "stock_market": g("stock_market"),
        }));
    }
    items.sort_by(|a, b| {
        let slot = |x: &Value| x["slot"].as_u64().unwrap_or(0);
        let dk = |x: &Value| {
            let d = x["vol_date"].as_str().unwrap_or("");
            if !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()) {
                -d.parse::<i64>().unwrap_or(0)
            } else {
                0
            }
        };
        let code = |x: &Value| x["code"].as_str().unwrap_or("").to_string();
        (slot(a), dk(a), code(a)).cmp(&(slot(b), dk(b), code(b)))
    });
    let slots: Vec<Value> = (0..SLOT_LABELS.len())
        .map(|i| {
            json!({
                "slot": i,
                "label": SLOT_LABELS[i],
                "count": items.iter().filter(|x| x["slot"].as_u64() == Some(i as u64)).count(),
            })
        })
        .collect();
    Ok(json!({
        "items": items,
        "slots": slots,
        "as_of": end,
        "trading_days": days,
    }))
}

// ---------------------------------------------------------------- store
pub async fn rows(state: &AppState, start: &str, end: &str) -> AppResult<Vec<RowMap>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT * FROM cb_volume_pool WHERE date BETWEEN ? AND ? ORDER BY date, code",
        &[DbVal::text(start), DbVal::text(end)],
    )
    .await?;
    Ok(crate::codes::drop_bj_rows(rows, &["code", "stock_code"]))
}

pub async fn exists(state: &AppState) -> AppResult<bool> {
    db::exists(&state.db, "SELECT 1 FROM cb_volume_pool LIMIT 1", &[]).await
}

pub async fn dates(state: &AppState, n: i64) -> AppResult<Vec<String>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT DISTINCT date FROM cb_volume_pool ORDER BY date DESC LIMIT ?",
        &[DbVal::Int(n)],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// 可转债放量日留痕：按 (date, code) 幂等 upsert。
pub async fn save_pool(state: &AppState, rows: &[RowMap]) -> AppResult<usize> {
    let rows = crate::codes::drop_bj_rows(rows.to_vec(), &["code", "stock_code"]);
    if rows.is_empty() {
        return Ok(0);
    }
    db::upsert_many(&state.db, "cb_volume_pool", &rows, &["date", "code"]).await
}

/// 只保留最近 keep_days 个自然日的放量快照。
pub async fn prune(state: &AppState, keep_days: i64) -> AppResult<u64> {
    let cutoff = (crate::time::now_cn().date_naive() - chrono::Duration::days(keep_days))
        .format("%Y%m%d")
        .to_string();
    db::execute(
        &state.db,
        "DELETE FROM cb_volume_pool WHERE date < ?",
        &[DbVal::Text(cutoff)],
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_labels_unique() {
        let set: std::collections::HashSet<&str> = SLOT_LABELS.iter().copied().collect();
        assert_eq!(set.len(), 9);
    }

    #[test]
    fn empty_payload_shape() {
        let v = empty_payload();
        assert!(v["items"].as_array().unwrap().is_empty());
        assert_eq!(v["slots"].as_array().unwrap().len(), 9);
        assert!(v["as_of"].is_null());
    }
}
