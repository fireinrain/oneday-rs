//! track 子系统数据访问（对齐 `app/data/store.py` 中 track_* 函数）。
use serde_json::{Map, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;

const TRACK_POOL_COLS: [&str; 38] = [
    "code",
    "name",
    "zt_date",
    "zt_close",
    "zt_open",
    "zt_low",
    "zt_volume",
    "zt_amount",
    "zt_turnover",
    "zt_consecutive",
    "zt_first_seal",
    "zt_break_count",
    "zt_industry",
    "support_close",
    "support_half",
    "support_open",
    "support_low",
    "status",
    "days_since_zt",
    "latest_date",
    "latest_close",
    "pull_pct",
    "vol_ratio",
    "avg_vol_ratio",
    "support_level",
    "entry_signal",
    "entry_score",
    "entry_price",
    "entry_stop",
    "latest_raw",
    "entry_raw",
    "entry_stop_raw",
    "entry_confirm",
    "exit_date",
    "exit_reason",
    "meta_json",
    "created_at",
    "updated_at",
];

pub async fn get_track_by_code_zt(
    state: &AppState,
    code: &str,
    zt_date: &str,
) -> AppResult<Option<RowMap>> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM track_pool WHERE code = ? AND zt_date = ?",
        &[DbVal::text(code), DbVal::text(zt_date)],
    )
    .await
}

pub async fn add_track_pool(state: &AppState, row: &Map<String, Value>) -> AppResult<Option<i64>> {
    let code = row.get("code").and_then(Value::as_str).unwrap_or("");
    if crate::codes::is_bj_code(code) {
        return Err(crate::error::AppError::bad_request(crate::codes::BJ_REJECT));
    }
    if get_track_by_code_zt(
        state,
        row.get("code").and_then(Value::as_str).unwrap_or(""),
        row.get("zt_date").and_then(Value::as_str).unwrap_or(""),
    )
    .await?
    .is_some()
    {
        return Ok(None);
    }
    let mut cols: Vec<&str> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    let now = crate::time::now_iso_secs();
    for k in TRACK_POOL_COLS {
        let v = if k == "created_at" || k == "updated_at" {
            Value::String(now.clone())
        } else if k == "status" {
            row.get(k)
                .cloned()
                .unwrap_or_else(|| Value::String("watching".into()))
        } else if k == "days_since_zt" {
            Value::Number(0.into())
        } else {
            match row.get(k) {
                Some(v) if !v.is_null() => v.clone(),
                _ => continue,
            }
        };
        cols.push(k);
        binds.push(DbVal::from_json(&v));
    }
    let ph = vec!["?"; cols.len()].join(",");
    let id = db::insert(
        &state.db,
        &format!("INSERT INTO track_pool ({}) VALUES ({ph})", cols.join(", ")),
        &binds,
    )
    .await?;
    Ok(Some(id))
}

pub async fn distinct_track_zt_dates(state: &AppState) -> AppResult<Vec<String>> {
    let rows = db::fetch_all(&state.db, "SELECT DISTINCT zt_date FROM track_pool", &[]).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("zt_date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

pub async fn update_track_pool(
    state: &AppState,
    tid: i64,
    fields: &[(String, DbVal)],
) -> AppResult<()> {
    let mut sets: Vec<String> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    for (k, v) in fields {
        if !TRACK_POOL_COLS.contains(&k.as_str()) {
            continue;
        }
        sets.push(format!("{k} = ?"));
        binds.push(v.clone());
    }
    if sets.is_empty() {
        return Ok(());
    }
    sets.push("updated_at = ?".into());
    binds.push(DbVal::text(crate::time::now_iso_secs()));
    binds.push(DbVal::Int(tid));
    db::execute(
        &state.db,
        &format!("UPDATE track_pool SET {} WHERE id = ?", sets.join(", ")),
        &binds,
    )
    .await?;
    Ok(())
}

pub async fn save_track_daily(state: &AppState, rows: &[RowMap]) -> AppResult<usize> {
    db::upsert_many(&state.db, "track_daily", rows, &["track_id", "date"]).await
}

/// 硬删除废票并连带删明细（对齐 `store.purge_track_dead`）。
pub async fn purge_track_dead(state: &AppState, days: i64, dry_run: bool) -> AppResult<Value> {
    let dead = "status IN ('exited','expired')";
    let active = "status NOT IN ('exited','expired')";
    let rules = [
        ("terminal", dead.to_string()),
        ("overdue", format!("{active} AND days_since_zt>{days}")),
        (
            "bearish",
            format!(
                "{active} AND days_since_zt>=4 AND days_since_zt<={days} \
                 AND id IN (SELECT d.track_id FROM track_daily d \
                   WHERE d.above_ma5=0 AND d.above_ma10=0 \
                     AND d.date=(SELECT MAX(d2.date) FROM track_daily d2 \
                                 WHERE d2.track_id=d.track_id))"
            ),
        ),
    ];
    let mut counts = serde_json::Map::new();
    for (name, cond) in &rules {
        let c = db::count(
            &state.db,
            &format!("SELECT COUNT(*) FROM track_pool WHERE {cond}"),
            &[],
        )
        .await?;
        counts.insert((*name).to_string(), Value::from(c));
    }
    let total: i64 = rules
        .iter()
        .map(|(name, _)| counts[*name].as_i64().unwrap_or(0))
        .sum();
    let cond_all = rules
        .iter()
        .map(|(_, c)| format!("({c})"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let daily = db::count(
        &state.db,
        &format!(
            "SELECT COUNT(*) FROM track_daily WHERE track_id IN \
             (SELECT id FROM track_pool WHERE {cond_all})"
        ),
        &[],
    )
    .await?;
    let deleted = if dry_run || total == 0 {
        0
    } else {
        let mut tx = state.db.begin().await?;
        sqlx::query(&crate::db::dialect_sql(&format!(
            "DELETE FROM track_daily WHERE track_id IN \
             (SELECT id FROM track_pool WHERE {cond_all})"
        )))
        .execute(&mut *tx)
        .await?;
        sqlx::query(&crate::db::dialect_sql(&format!(
            "DELETE FROM track_pool WHERE {cond_all}"
        )))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        total
    };
    Ok(serde_json::json!({
        "dry_run": dry_run,
        "total": total,
        "daily": daily,
        "by_rule": counts,
        "deleted": deleted,
    }))
}
