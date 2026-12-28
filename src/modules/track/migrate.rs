//! 涨停跟踪支撑位存量修复（对齐 `app/track/migrate.py`），由日更每天最多运行一次。
use serde_json::{json, Map, Value};

use crate::db::{self, RowMap};
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use super::engine::{shift_date, MAX_TRACK_DAYS};
use super::support::{compute_supports, nearest_support, DEGENERATE_SPREAD};

fn num(row: &RowMap, k: &str) -> f64 {
    row.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}
fn opt_num(row: &RowMap, k: &str) -> Option<f64> {
    row.get(k).and_then(Value::as_f64)
}
fn str_<'a>(row: &'a RowMap, k: &str) -> &'a str {
    row.get(k).and_then(Value::as_str).unwrap_or("")
}

fn is_redone(raw: Option<&str>, support_low: Option<f64>) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(raw.unwrap_or("{}")) else {
        return false;
    };
    if v.get("support_rejudged").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    let (Some(old), Some(cur)) = (
        v.get("support_rejudged_low").and_then(Value::as_f64),
        support_low,
    ) else {
        return false;
    };
    (old - cur).abs() < 1e-6
}

fn mark(raw: Option<&str>, support_low: Option<f64>) -> String {
    let mut base: Map<String, Value> = raw
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    base.insert("support_rejudged".into(), Value::Bool(true));
    base.insert(
        "support_rejudged_low".into(),
        support_low.map(Value::from).unwrap_or(Value::Null),
    );
    Value::Object(base).to_string()
}

/// 1. 把坍缩的一字板支撑位换成降级后的值。
async fn backfill_supports(state: &AppState) -> AppResult<Value> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT id, code, zt_date, zt_close, zt_open, zt_low, support_open \
         FROM track_pool ORDER BY id",
        &[],
    )
    .await?;
    let total = rows.len();
    let mut degenerate = 0i64;
    let mut fixed: Vec<(i64, (f64, f64, f64, f64))> = Vec::new();
    for r in &rows {
        let zt_close = num(r, "zt_close");
        if zt_close <= 0.0 {
            continue;
        }
        if (zt_close - num(r, "zt_low")).abs() / zt_close >= DEGENERATE_SPREAD {
            continue;
        }
        degenerate += 1;
        if opt_num(r, "support_open").unwrap_or(0.0) < zt_close * (1.0 - DEGENERATE_SPREAD) {
            continue;
        }
        let hist = store::get_kline_adjust(
            &state.db,
            str_(r, "code"),
            &shift_date(str_(r, "zt_date"), -10),
            str_(r, "zt_date"),
            "qfq",
            Some(str_(r, "zt_date")),
        )
        .await?;
        let prev_k = if hist.len() > 1 {
            Some(&hist[hist.len() - 2])
        } else {
            None
        };
        let supports = compute_supports(
            zt_close,
            num(r, "zt_open"),
            num(r, "zt_low"),
            prev_k.and_then(|x| opt_num(x, "close")),
            prev_k.and_then(|x| opt_num(x, "low")),
        );
        if supports.2 >= supports.0 * (1.0 - DEGENERATE_SPREAD) {
            continue;
        }
        fixed.push((r.get("id").and_then(Value::as_i64).unwrap_or(0), supports));
    }
    if !fixed.is_empty() {
        let mut tx = state.db.begin().await?;
        for (tid, s) in &fixed {
            sqlx::query(&crate::db::dialect_sql(
                "UPDATE track_pool SET support_close=?, support_half=?, support_open=?, support_low=? \
                 WHERE id=?",
            ))
            .bind(s.0)
            .bind(s.1)
            .bind(s.2)
            .bind(s.3)
            .bind(*tid)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
    }
    Ok(json!({"scanned": total, "degenerate": degenerate, "fixed": fixed.len()}))
}

/// 用修正后的支撑位重算 `track_daily.above_support`。
async fn backfill_above_support(state: &AppState) -> AppResult<i64> {
    let pools = db::fetch_all(
        &state.db,
        "SELECT id, support_close, support_half, support_open, support_low FROM track_pool",
        &[],
    )
    .await?;
    let mut sup = std::collections::HashMap::new();
    for r in &pools {
        if let (Some(id), Some(c)) = (
            r.get("id").and_then(Value::as_i64),
            opt_num(r, "support_close"),
        ) {
            sup.insert(
                id,
                (
                    c,
                    num(r, "support_half"),
                    num(r, "support_open"),
                    num(r, "support_low"),
                ),
            );
        }
    }
    let daily = db::fetch_all(
        &state.db,
        "SELECT track_id, date, close FROM track_daily",
        &[],
    )
    .await?;
    let mut tx = state.db.begin().await?;
    let mut count = 0i64;
    for r in &daily {
        let Some(tid) = r.get("track_id").and_then(Value::as_i64) else {
            continue;
        };
        let Some(s) = sup.get(&tid) else {
            continue;
        };
        let lvl = nearest_support(num(r, "close"), s.0, s.1, s.2, s.3);
        sqlx::query(&crate::db::dialect_sql(
            "UPDATE track_daily SET above_support=? WHERE track_id=? AND date=?",
        ))
        .bind(lvl)
        .bind(tid)
        .bind(str_(r, "date"))
        .execute(&mut *tx)
        .await?;
        count += 1;
    }
    tx.commit().await?;
    Ok(count)
}

/// 2. 把被误判为 `exited/broken_support` 的行复位到 watching 以便用新支撑位重判。
async fn reset_misjudged(state: &AppState) -> AppResult<Value> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT id, zt_close, support_open, support_low, days_since_zt, meta_json \
         FROM track_pool WHERE status='exited' AND exit_reason='broken_support' ORDER BY id",
        &[],
    )
    .await?;
    let mut targets: Vec<(i64, String)> = Vec::new();
    let mut redone = 0i64;
    let mut past_deadline = 0i64;
    for r in &rows {
        let zt_close = num(r, "zt_close");
        if zt_close <= 0.0 {
            continue;
        }
        if opt_num(r, "support_open").unwrap_or(0.0) >= zt_close * (1.0 - DEGENERATE_SPREAD) {
            continue;
        }
        if r.get("days_since_zt").and_then(Value::as_i64).unwrap_or(0) > MAX_TRACK_DAYS {
            past_deadline += 1;
            continue;
        }
        if is_redone(
            r.get("meta_json").and_then(Value::as_str),
            opt_num(r, "support_low"),
        ) {
            redone += 1;
            continue;
        }
        targets.push((
            r.get("id").and_then(Value::as_i64).unwrap_or(0),
            mark(
                r.get("meta_json").and_then(Value::as_str),
                opt_num(r, "support_low"),
            ),
        ));
    }
    if targets.is_empty() {
        return Ok(json!({
            "candidates": rows.len(), "reset": 0, "redone": redone,
            "past_deadline": past_deadline, "daily_backfilled": 0,
        }));
    }
    let mut tx = state.db.begin().await?;
    for (tid, meta) in &targets {
        sqlx::query(&crate::db::dialect_sql(
            "UPDATE track_pool SET status='watching', exit_reason=NULL, exit_date=NULL, meta_json=? \
             WHERE id=?",
        ))
        .bind(meta)
        .bind(*tid)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let backfilled = backfill_above_support(state).await?;
    Ok(json!({
        "candidates": rows.len(), "reset": targets.len(), "redone": redone,
        "past_deadline": past_deadline, "daily_backfilled": backfilled,
    }))
}

/// 3. 修 `exit_date` 的 ISO 格式 → `YYYYMMDD`。
async fn fix_exit_dates(state: &AppState) -> AppResult<i64> {
    let bad = db::count(
        &state.db,
        "SELECT COUNT(*) FROM track_pool WHERE exit_date IS NOT NULL AND LENGTH(exit_date)<>8",
        &[],
    )
    .await?;
    if bad > 0 {
        db::execute(
            &state.db,
            "UPDATE track_pool SET exit_date=REPLACE(REPLACE(SUBSTR(exit_date,1,10),'-',''),':','') \
             WHERE exit_date IS NOT NULL AND LENGTH(exit_date)<>8",
            &[],
        )
        .await?;
    }
    Ok(bad)
}

/// 三步按序执行（对齐 `migrate.run_migration`）。
pub async fn run_migration(state: &AppState) -> AppResult<Value> {
    let a = backfill_supports(state).await?;
    let b = reset_misjudged(state).await?;
    let d = fix_exit_dates(state).await?;
    Ok(json!({"backfill": a, "reset": b, "date_fixed": d}))
}

/// 日更入口：每天最多一次（fetch:track_support:<date> meta 标记）。
pub async fn daily_migration(state: &AppState, today: &str) -> AppResult<Option<Value>> {
    let key = format!("fetch:track_support:{today}");
    if db::get_meta(&state.db, &key).await?.is_some() {
        return Ok(None);
    }
    let res = run_migration(state).await?;
    db::set_meta(&state.db, &key, "1").await?;
    Ok(Some(res))
}
