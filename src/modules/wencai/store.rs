//! 问财收藏/策略订阅持久化（对齐 `app/data/wencai_store.py`）。
use serde_json::{json, Map, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;

pub fn now_text() -> String {
    crate::time::now_cn()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

pub fn today_text() -> String {
    crate::time::now_cn().format("%Y%m%d").to_string()
}

fn s(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

pub fn favorite_view(r: &RowMap) -> Value {
    json!({
        "id": r.get("id").and_then(Value::as_i64).unwrap_or(0),
        "question": s(r.get("question")),
        "query_type": s(r.get("query_type")),
        "note": s(r.get("note")),
        "created_at": s(r.get("created_at")),
    })
}

pub fn subscription_view(r: &RowMap) -> Value {
    json!({
        "id": r.get("id").and_then(Value::as_i64).unwrap_or(0),
        "name": s(r.get("name")),
        "question": s(r.get("question")),
        "query_type": s(r.get("query_type")),
        "enabled": r.get("enabled").and_then(Value::as_i64).unwrap_or(0) != 0,
        "last_run_date": s(r.get("last_run_date")),
        "last_status": s(r.get("last_status")),
        "last_message": s(r.get("last_message")),
        "last_row_count": r.get("last_row_count").and_then(Value::as_i64).unwrap_or(0),
        "created_at": s(r.get("created_at")),
        "updated_at": s(r.get("updated_at")),
    })
}

pub fn run_view(r: &RowMap) -> Value {
    json!({
        "id": r.get("id").and_then(Value::as_i64).unwrap_or(0),
        "subscription_id": r.get("subscription_id").and_then(Value::as_i64).unwrap_or(0),
        "trade_date": s(r.get("trade_date")),
        "question": s(r.get("question")),
        "query_type": s(r.get("query_type")),
        "status": s(r.get("status")),
        "row_count": r.get("row_count").and_then(Value::as_i64).unwrap_or(0),
        "picked_count": r.get("picked_count").and_then(Value::as_i64).unwrap_or(0),
        "attempts": r.get("attempts").and_then(Value::as_i64).unwrap_or(0),
        "message": s(r.get("message")),
        "started_at": s(r.get("started_at")),
        "finished_at": s(r.get("finished_at")),
    })
}

pub async fn list_favorites(state: &AppState, user_id: i64) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM wencai_favorite WHERE user_id = ? ORDER BY id DESC",
        &[DbVal::Int(user_id)],
    )
    .await
}

pub async fn find_favorite(
    state: &AppState,
    user_id: i64,
    hash: &str,
) -> AppResult<Option<RowMap>> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM wencai_favorite WHERE user_id = ? AND question_hash = ?",
        &[DbVal::Int(user_id), DbVal::text(hash)],
    )
    .await
}

pub async fn add_favorite(
    state: &AppState,
    user_id: i64,
    question: &str,
    query_type: &str,
    hash: &str,
    note: Option<&str>,
) -> AppResult<RowMap> {
    let mut row = RowMap::new();
    row.insert("user_id".into(), json!(user_id));
    row.insert("question".into(), json!(question));
    row.insert("query_type".into(), json!(query_type));
    row.insert("question_hash".into(), json!(hash));
    row.insert("note".into(), note.map(|x| json!(x)).unwrap_or(Value::Null));
    row.insert("created_at".into(), json!(now_text()));
    db::upsert_row(
        &state.db,
        "wencai_favorite",
        &row,
        &["user_id", "question_hash"],
    )
    .await?;
    Ok(find_favorite(state, user_id, hash).await?.unwrap_or(row))
}

pub async fn delete_favorite(state: &AppState, user_id: i64, fid: i64) -> AppResult<u64> {
    db::execute(
        &state.db,
        "DELETE FROM wencai_favorite WHERE id = ? AND user_id = ?",
        &[DbVal::Int(fid), DbVal::Int(user_id)],
    )
    .await
}

pub async fn list_subscriptions(state: &AppState, user_id: i64) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM wencai_subscription WHERE user_id = ? ORDER BY id DESC",
        &[DbVal::Int(user_id)],
    )
    .await
}

pub async fn list_enabled_subscriptions(state: &AppState) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM wencai_subscription WHERE enabled = 1 ORDER BY id ASC",
        &[],
    )
    .await
}

pub async fn get_subscription(state: &AppState, sid: i64) -> AppResult<Option<RowMap>> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM wencai_subscription WHERE id = ?",
        &[DbVal::Int(sid)],
    )
    .await
}

pub async fn find_subscription_hash(
    state: &AppState,
    user_id: i64,
    hash: &str,
) -> AppResult<Option<RowMap>> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM wencai_subscription WHERE user_id = ? AND question_hash = ?",
        &[DbVal::Int(user_id), DbVal::text(hash)],
    )
    .await
}

pub async fn create_subscription(
    state: &AppState,
    user_id: i64,
    name: &str,
    question: &str,
    query_type: &str,
    hash: &str,
    enabled: bool,
) -> AppResult<RowMap> {
    let ts = now_text();
    let mut row = RowMap::new();
    for (k, v) in [
        ("user_id", json!(user_id)),
        ("name", json!(name)),
        ("question", json!(question)),
        ("query_type", json!(query_type)),
        ("question_hash", json!(hash)),
        ("enabled", json!(if enabled { 1 } else { 0 })),
        ("created_at", json!(ts)),
        ("updated_at", json!(ts)),
    ] {
        row.insert(k.into(), v);
    }
    db::upsert_row(
        &state.db,
        "wencai_subscription",
        &row,
        &["user_id", "question_hash"],
    )
    .await?;
    Ok(find_subscription_hash(state, user_id, hash)
        .await?
        .unwrap_or(row))
}

#[allow(clippy::too_many_arguments)]
pub async fn update_subscription(
    state: &AppState,
    sid: i64,
    name: &str,
    question: &str,
    query_type: &str,
    hash: &str,
    enabled: bool,
    changed: bool,
) -> AppResult<()> {
    let ts = now_text();
    let mut sql = "UPDATE wencai_subscription SET name = ?, question = ?, query_type = ?, question_hash = ?, enabled = ?, updated_at = ?".to_string();
    let mut binds = vec![
        DbVal::text(name),
        DbVal::text(question),
        DbVal::text(query_type),
        DbVal::text(hash),
        DbVal::Int(if enabled { 1 } else { 0 }),
        DbVal::text(ts),
    ];
    if changed {
        sql.push_str(
            ", last_run_date = NULL, last_status = NULL, last_message = NULL, last_row_count = 0",
        );
    }
    sql.push_str(" WHERE id = ?");
    binds.push(DbVal::Int(sid));
    db::execute(&state.db, &sql, &binds).await?;
    Ok(())
}

pub async fn delete_subscription(state: &AppState, sid: i64) -> AppResult<u64> {
    let mut tx = state.db.begin().await?;
    let d1 =
        crate::db::dialect_sql("DELETE FROM wencai_subscription_pick WHERE subscription_id = ?");
    sqlx::query(&d1).bind(sid).execute(&mut *tx).await?;
    let d2 =
        crate::db::dialect_sql("DELETE FROM wencai_subscription_run WHERE subscription_id = ?");
    sqlx::query(&d2).bind(sid).execute(&mut *tx).await?;
    let d3 = crate::db::dialect_sql("DELETE FROM wencai_subscription WHERE id = ?");
    let res = sqlx::query(&d3).bind(sid).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(res.rows_affected())
}

pub async fn get_run_by_date(state: &AppState, sid: i64, date: &str) -> AppResult<Option<RowMap>> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM wencai_subscription_run WHERE subscription_id = ? AND trade_date = ?",
        &[DbVal::Int(sid), DbVal::text(date)],
    )
    .await
}

pub async fn get_run(state: &AppState, sid: i64, rid: i64) -> AppResult<Option<RowMap>> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM wencai_subscription_run WHERE id = ? AND subscription_id = ?",
        &[DbVal::Int(rid), DbVal::Int(sid)],
    )
    .await
}

pub async fn list_runs(state: &AppState, sid: i64, limit: i64) -> AppResult<Vec<RowMap>> {
    db::fetch_all(&state.db, "SELECT * FROM wencai_subscription_run WHERE subscription_id = ? ORDER BY trade_date DESC, id DESC LIMIT ?", &[DbVal::Int(sid), DbVal::Int(limit)]).await
}

pub async fn list_picks(state: &AppState, run_id: i64) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM wencai_subscription_pick WHERE run_id = ? ORDER BY id ASC",
        &[DbVal::Int(run_id)],
    )
    .await
}

pub async fn save_run(
    state: &AppState,
    run: &Map<String, Value>,
    picks: &[Value],
) -> AppResult<i64> {
    // 硬性范围：北交所不进订阅入选快照
    let picks: Vec<Value> = picks
        .iter()
        .filter(|p| {
            let code = p.get("code").and_then(Value::as_str).unwrap_or("");
            !crate::codes::is_bj_code(code)
        })
        .cloned()
        .collect();
    let mut tx = state.db.begin().await?;
    let sid = run
        .get("subscription_id")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let trade_date = run
        .get("trade_date")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    // dynamic upsert only columns present
    let cols: Vec<&str> = run.keys().map(String::as_str).collect();
    let vals: Vec<DbVal> = run.values().map(DbVal::from_json).collect();
    let sql = crate::db::dialect_sql(&crate::db::upsert_sql_for(
        crate::db::dialect(),
        "wencai_subscription_run",
        &cols,
        &["subscription_id", "trade_date"],
    ));
    let mut q = sqlx::query(&sql);
    for b in vals {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(v),
            DbVal::Real(v) => q.bind(v),
            DbVal::Text(v) => q.bind(v),
        };
    }
    q.execute(&mut *tx).await?;
    let run_id: i64 = sqlx::query_scalar(&crate::db::dialect_sql(
        "SELECT id FROM wencai_subscription_run WHERE subscription_id = ? AND trade_date = ?",
    ))
    .bind(sid)
    .bind(&trade_date)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM wencai_subscription_pick WHERE run_id = ?",
    ))
    .bind(run_id)
    .execute(&mut *tx)
    .await?;
    for p in picks {
        let mut obj = p.as_object().cloned().unwrap_or_default();
        obj.insert("run_id".into(), json!(run_id));
        let mut row = RowMap::new();
        row.insert("run_id".into(), json!(run_id));
        for k in [
            "subscription_id",
            "trade_date",
            "code",
            "name",
            "pick_price",
            "change_pct",
            "created_at",
        ] {
            row.insert(k.into(), obj.get(k).cloned().unwrap_or(Value::Null));
        }
        let kcols: Vec<&str> = row.keys().map(String::as_str).collect();
        let ks = crate::db::dialect_sql(&crate::db::upsert_sql_for(
            crate::db::dialect(),
            "wencai_subscription_pick",
            &kcols,
            &["run_id", "code"],
        ));
        let kb: Vec<DbVal> = row.values().map(DbVal::from_json).collect();
        let mut q2 = sqlx::query(&ks);
        for b in kb {
            q2 = match b {
                DbVal::Null => q2.bind(Option::<String>::None),
                DbVal::Int(v) => q2.bind(v),
                DbVal::Real(v) => q2.bind(v),
                DbVal::Text(v) => q2.bind(v),
            };
        }
        q2.execute(&mut *tx).await?;
    }
    let last_msg = run.get("message").cloned().unwrap_or(Value::Null);
    let row_count = run.get("row_count").and_then(Value::as_i64).unwrap_or(0);
    let status = run.get("status").and_then(Value::as_str).unwrap_or("");
    let finished = run
        .get("finished_at")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(now_text);
    let upd = "UPDATE wencai_subscription SET last_run_date = ?, last_status = ?, last_message = ?, last_row_count = ?, updated_at = ? WHERE id = ?";
    let binds = vec![
        DbVal::text(&trade_date),
        DbVal::text(status),
        DbVal::from_json(&last_msg),
        DbVal::Int(row_count),
        DbVal::text(finished),
        DbVal::Int(sid),
    ];
    let us = crate::db::dialect_sql(upd);
    let mut uq = sqlx::query(&us);
    for b in binds {
        uq = match b {
            DbVal::Null => uq.bind(Option::<String>::None),
            DbVal::Int(v) => uq.bind(v),
            DbVal::Real(v) => uq.bind(v),
            DbVal::Text(v) => uq.bind(v),
        };
    }
    uq.execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(run_id)
}

pub async fn is_trading_day(state: &AppState, date: &str) -> AppResult<Option<bool>> {
    let v = db::fetch_scalar_i64(
        &state.db,
        "SELECT is_open FROM trade_calendar WHERE cal_date = ?",
        &[DbVal::text(date)],
    )
    .await?;
    Ok(v.map(|x| x != 0))
}

pub async fn latest_open_day_on_or_before(
    state: &AppState,
    date: &str,
) -> AppResult<Option<String>> {
    db::fetch_scalar_str(
        &state.db,
        "SELECT MAX(cal_date) FROM trade_calendar WHERE is_open = 1 AND cal_date <= ?",
        &[DbVal::text(date)],
    )
    .await
}

pub async fn latest_kline_many(
    state: &AppState,
    codes: &[String],
) -> AppResult<std::collections::HashMap<String, RowMap>> {
    let mut out = std::collections::HashMap::new();
    let mut uniq: Vec<String> = codes
        .iter()
        .filter(|c| !c.is_empty() && !crate::codes::is_bj_code(c))
        .cloned()
        .collect();
    uniq.sort();
    uniq.dedup();
    for chunk in uniq.chunks(400) {
        let ph = vec!["?"; chunk.len()].join(",");
        let binds: Vec<DbVal> = chunk.iter().map(DbVal::text).collect();
        let rows = db::fetch_all(&state.db, &format!("SELECT code, MAX(date) AS max_date FROM daily_kline WHERE code IN ({ph}) GROUP BY code"), &binds).await?;
        let mut pairs = Vec::new();
        for r in rows {
            if let (Some(c), Some(d)) = (
                r.get("code").and_then(Value::as_str),
                r.get("max_date").and_then(Value::as_str),
            ) {
                pairs.push((c.to_string(), d.to_string()));
            }
        }
        if pairs.is_empty() {
            continue;
        }
        let mut ors = Vec::new();
        let mut kb: Vec<DbVal> = Vec::new();
        for (c, d) in &pairs {
            ors.push("(code = ? AND date = ?)");
            kb.push(DbVal::text(c));
            kb.push(DbVal::text(d));
        }
        let sql = format!(
            "SELECT code, date, close FROM daily_kline WHERE {}",
            ors.join(" OR ")
        );
        for r in db::fetch_all(&state.db, &sql, &kb).await? {
            if let Some(c) = r.get("code").and_then(Value::as_str) {
                let mut m = RowMap::new();
                m.insert("date".into(), r.get("date").cloned().unwrap_or(Value::Null));
                m.insert(
                    "close".into(),
                    r.get("close").cloned().unwrap_or(Value::Null),
                );
                out.insert(c.to_string(), m);
            }
        }
    }
    Ok(out)
}

pub fn row_f(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(x)) => x.as_f64(),
        Some(Value::String(x)) => x.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}
