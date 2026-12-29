//! 游戏数据访问（对齐 `app/data/store.py` 的 game_* 段）。
use serde_json::Value;

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;

pub async fn create_session(state: &AppState, capital: f64, days: i64) -> AppResult<i64> {
    db::insert(
        &state.db,
        "INSERT INTO game_session (code, name, capital, days, day_index, position, cash, cost_basis, status, created_at) \
         VALUES ('', '', ?, ?, 0, 0, ?, 0, 'active', ?)",
        &[
            DbVal::Real(capital),
            DbVal::Int(days),
            DbVal::Real(capital),
            DbVal::Text(crate::time::now_iso_secs()),
        ],
    )
    .await
}

const SESSION_COLS: [&str; 20] = [
    "mode",
    "style",
    "blind",
    "warm_start",
    "code",
    "name",
    "day_index",
    "position",
    "cash",
    "cost_basis",
    "status",
    "start_date",
    "end_date",
    "final_assets",
    "final_ret_pct",
    "metrics_json",
    "finished_at",
    "capital",
    "days",
    "created_at",
];

pub async fn update_session(state: &AppState, sid: i64, fields: &[(&str, DbVal)]) -> AppResult<()> {
    let mut sets: Vec<String> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    for (k, v) in fields {
        if !SESSION_COLS.contains(k) {
            continue;
        }
        sets.push(format!("{k} = ?"));
        binds.push(v.clone());
    }
    if sets.is_empty() {
        return Ok(());
    }
    binds.push(DbVal::Int(sid));
    db::execute(
        &state.db,
        &format!("UPDATE game_session SET {} WHERE id = ?", sets.join(", ")),
        &binds,
    )
    .await?;
    Ok(())
}

pub async fn get_session(state: &AppState, sid: i64) -> AppResult<Option<RowMap>> {
    let row = db::fetch_one(
        &state.db,
        "SELECT * FROM game_session WHERE id = ?",
        &[DbVal::Int(sid)],
    )
    .await?;
    Ok(row.filter(|r| {
        !r.get("code")
            .map(crate::codes::is_bj_value)
            .unwrap_or(false)
    }))
}

pub async fn list_sessions(state: &AppState, limit: i64, offset: i64) -> AppResult<Vec<RowMap>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT * FROM game_session ORDER BY id DESC LIMIT ? OFFSET ?",
        &[DbVal::Int(limit), DbVal::Int(offset)],
    )
    .await?;
    Ok(crate::codes::drop_bj_rows(rows, &["code"]))
}

pub async fn count_sessions(state: &AppState) -> AppResult<i64> {
    let cond = crate::codes::non_bj_sql_condition("code");
    db::count(
        &state.db,
        &format!("SELECT COUNT(*) FROM game_session WHERE {cond}"),
        &[],
    )
    .await
}

pub async fn delete_session(state: &AppState, sid: i64) -> AppResult<u64> {
    let mut tx = state.db.begin().await?;
    for table in ["game_step", "game_trade", "game_bar"] {
        sqlx::query(&crate::db::dialect_sql(&format!(
            "DELETE FROM {table} WHERE session_id = ?"
        )))
        .bind(sid)
        .execute(&mut *tx)
        .await?;
    }
    let res = sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM game_session WHERE id = ?",
    ))
    .bind(sid)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(res.rows_affected())
}

/// `add_game_step`：缺省列补齐为源实现的默认值，按 (session_id, day) upsert。
pub async fn add_step(
    state: &AppState,
    sid: i64,
    day: i64,
    fields: &[(&str, Value)],
) -> AppResult<()> {
    let mut row = RowMap::new();
    row.insert("session_id".into(), Value::from(sid));
    row.insert("day".into(), Value::from(day));
    row.insert("date".into(), Value::Null);
    row.insert("close".into(), Value::Null);
    row.insert("action".into(), Value::from("hold"));
    row.insert("position".into(), Value::from(0));
    row.insert("cash".into(), Value::from(0));
    row.insert("assets".into(), Value::Null);
    row.insert("realized".into(), Value::from(0));
    row.insert("predict".into(), Value::Null);
    row.insert("hit".into(), Value::Null);
    for (k, v) in fields {
        row.insert((*k).to_string(), v.clone());
    }
    db::upsert_row(&state.db, "game_step", &row, &["session_id", "day"]).await
}

pub async fn get_steps(state: &AppState, sid: i64) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM game_step WHERE session_id = ? ORDER BY day",
        &[DbVal::Int(sid)],
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn add_trade(
    state: &AppState,
    sid: i64,
    buy_date: Option<&str>,
    sell_date: &str,
    buy_price: f64,
    sell_price: f64,
    shares: i64,
    pnl: f64,
    pnl_pct: f64,
) -> AppResult<()> {
    db::execute(
        &state.db,
        "INSERT INTO game_trade (session_id, buy_date, sell_date, buy_price, sell_price, shares, pnl, pnl_pct) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            DbVal::Int(sid),
            DbVal::opt_text(buy_date.map(str::to_string)),
            DbVal::text(sell_date),
            DbVal::Real(buy_price),
            DbVal::Real(sell_price),
            DbVal::Int(shares),
            DbVal::Real(pnl),
            DbVal::Real(pnl_pct),
        ],
    )
    .await?;
    Ok(())
}

pub async fn get_trades(state: &AppState, sid: i64) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM game_trade WHERE session_id = ? ORDER BY id",
        &[DbVal::Int(sid)],
    )
    .await
}

pub async fn save_bars(state: &AppState, sid: i64, bars: &[RowMap]) -> AppResult<()> {
    let rows: Vec<RowMap> = bars
        .iter()
        .map(|b| {
            let mut r = RowMap::new();
            r.insert("session_id".into(), Value::from(sid));
            for k in [
                "day", "date", "open", "high", "low", "close", "volume", "amount",
            ] {
                r.insert(k.into(), b.get(k).cloned().unwrap_or(Value::Null));
            }
            r
        })
        .collect();
    db::upsert_many(&state.db, "game_bar", &rows, &["session_id", "day"]).await?;
    Ok(())
}

pub async fn get_bars(state: &AppState, sid: i64) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM game_bar WHERE session_id = ? ORDER BY day",
        &[DbVal::Int(sid)],
    )
    .await
}
