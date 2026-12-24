//! 日记数据访问（对齐 `app/data/store.py` 的 diary 段）。
use serde_json::Value;

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;

const COLS: [&str; 14] = [
    "date",
    "mood",
    "rating",
    "market_note",
    "trade_note",
    "reflect",
    "plan",
    "tags",
    "zt_count",
    "dt_count",
    "seal_rate",
    "total_amount",
    "profit_pct",
    "created_at",
];

fn keep(row: &RowMap) -> RowMap {
    row.iter()
        .filter(|(k, _)| COLS.contains(&k.as_str()) || k.as_str() == "updated_at")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub async fn save_diary(state: &AppState, row: &RowMap) -> AppResult<i64> {
    let date = row
        .get("date")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let now = crate::time::now_iso_secs();
    let existing = db::fetch_scalar_i64(
        &state.db,
        "SELECT id FROM diary WHERE date = ?",
        &[DbVal::text(&date)],
    )
    .await?;
    let mut data = keep(row);
    data.insert("date".into(), Value::from(date.clone()));
    data.insert("updated_at".into(), Value::from(now.clone()));
    // 对齐源 `store.save_diary`：已存在时走 UPDATE，不存在时 INSERT。
    // 不能用 `INSERT ... ON CONFLICT(date) DO UPDATE`：diary.id 是 AUTOINCREMENT，
    // 冲突更新也会消耗一个序号，导致后续新行 id 比源实现大。
    if let Some(id) = existing {
        let mut sets: Vec<String> = Vec::new();
        let mut binds: Vec<DbVal> = Vec::new();
        for (k, v) in &data {
            if k == "date" {
                continue;
            }
            sets.push(format!("\"{}\" = ?", k.replace('"', "\"\"")));
            binds.push(DbVal::from_json(v));
        }
        if !sets.is_empty() {
            binds.push(DbVal::Int(id));
            db::execute(
                &state.db,
                &format!("UPDATE diary SET {} WHERE id = ?", sets.join(", ")),
                &binds,
            )
            .await?;
        }
        Ok(id)
    } else {
        data.insert("created_at".into(), Value::from(now));
        let mut cols: Vec<String> = Vec::new();
        let mut binds: Vec<DbVal> = Vec::new();
        for (k, v) in &data {
            cols.push(format!("\"{}\"", k.replace('"', "\"\"")));
            binds.push(DbVal::from_json(v));
        }
        let ph = vec!["?"; cols.len()].join(",");
        let id = db::insert(
            &state.db,
            &format!("INSERT INTO diary ({}) VALUES ({ph})", cols.join(", ")),
            &binds,
        )
        .await?;
        Ok(id)
    }
}

pub async fn get_diary(state: &AppState, date: &str) -> AppResult<Option<RowMap>> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM diary WHERE date = ?",
        &[DbVal::text(date)],
    )
    .await
}

fn filters(start: &str, end: &str, mood: &str, tag: &str) -> (String, Vec<DbVal>) {
    let mut clauses: Vec<&str> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    if !start.is_empty() {
        clauses.push("date >= ?");
        binds.push(DbVal::text(start));
    }
    if !end.is_empty() {
        clauses.push("date <= ?");
        binds.push(DbVal::text(end));
    }
    if !mood.is_empty() {
        clauses.push("mood = ?");
        binds.push(DbVal::text(mood));
    }
    if !tag.is_empty() {
        clauses.push("tags LIKE ?");
        binds.push(DbVal::Text(format!("%{tag}%")));
    }
    let where_ = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    (where_, binds)
}

pub async fn list_diaries(
    state: &AppState,
    start: &str,
    end: &str,
    mood: &str,
    tag: &str,
    limit: i64,
    offset: i64,
) -> AppResult<Vec<RowMap>> {
    let (where_, mut binds) = filters(start, end, mood, tag);
    binds.push(DbVal::Int(limit));
    binds.push(DbVal::Int(offset));
    db::fetch_all(
        &state.db,
        &format!("SELECT * FROM diary{where_} ORDER BY date DESC LIMIT ? OFFSET ?"),
        &binds,
    )
    .await
}

pub async fn count_diaries(
    state: &AppState,
    start: &str,
    end: &str,
    mood: &str,
    tag: &str,
) -> AppResult<i64> {
    let (where_, binds) = filters(start, end, mood, tag);
    db::count(
        &state.db,
        &format!("SELECT COUNT(*) FROM diary{where_}"),
        &binds,
    )
    .await
}

pub async fn delete_diary(state: &AppState, date: &str) -> AppResult<bool> {
    let n = db::execute(
        &state.db,
        "DELETE FROM diary WHERE date = ?",
        &[DbVal::text(date)],
    )
    .await?;
    Ok(n > 0)
}

pub async fn clear_diaries(state: &AppState) -> AppResult<i64> {
    let cnt = db::count(&state.db, "SELECT COUNT(*) FROM diary", &[]).await?;
    db::execute(&state.db, "DELETE FROM diary", &[]).await?;
    Ok(cnt)
}

pub async fn profit_series(state: &AppState) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT date, profit_pct FROM diary WHERE profit_pct IS NOT NULL ORDER BY date ASC",
        &[],
    )
    .await
}

pub async fn export_all_diaries(state: &AppState) -> AppResult<Vec<RowMap>> {
    db::fetch_all(&state.db, "SELECT * FROM diary ORDER BY date DESC", &[]).await
}

pub async fn import_diaries(state: &AppState, rows: &[RowMap]) -> AppResult<usize> {
    let mut n = 0;
    for r in rows {
        if !r.contains_key("date") {
            continue;
        }
        let rid = save_diary(state, r).await?;
        if rid != 0 {
            n += 1;
        }
    }
    Ok(n)
}
