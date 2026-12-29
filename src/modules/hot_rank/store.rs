//! 热榜快照数据访问（对齐 `app/data/store.py` 的 hot_rank 段）。
use serde_json::Value;

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;

const COLS: [&str; 10] = [
    "snap_ts",
    "source",
    "code",
    "rank",
    "name",
    "rate",
    "price",
    "pct",
    "rank_chg",
    "hot_rank_chg",
];

pub async fn save_snapshot(state: &AppState, rows: &[RowMap]) -> AppResult<usize> {
    let clean: Vec<RowMap> = crate::codes::drop_bj_rows(
        rows.iter()
            .filter(|r| {
                let has = |k: &str| {
                    r.get(k)
                        .and_then(Value::as_str)
                        .map(|x| !x.is_empty())
                        .unwrap_or(false)
                };
                has("snap_ts") && has("source") && has("code")
            })
            .map(|r| {
                COLS.iter()
                    .map(|k| ((*k).to_string(), r.get(*k).cloned().unwrap_or(Value::Null)))
                    .collect()
            })
            .collect(),
        &["code"],
    );
    if clean.is_empty() {
        return Ok(0);
    }
    db::upsert_many(
        &state.db,
        "hot_rank_snapshot",
        &clean,
        &["snap_ts", "source", "code"],
    )
    .await?;
    Ok(clean.len())
}

pub async fn snapshot_exists(state: &AppState, ts: &str, source: &str) -> AppResult<bool> {
    db::exists(
        &state.db,
        "SELECT 1 FROM hot_rank_snapshot WHERE snap_ts = ? AND source = ?",
        &[DbVal::text(ts), DbVal::text(source)],
    )
    .await
}

pub async fn get_snapshot(state: &AppState, ts: &str) -> AppResult<Vec<RowMap>> {
    let cond = crate::codes::non_bj_sql_condition("code");
    db::fetch_all(
        &state.db,
        &format!(
            "SELECT * FROM hot_rank_snapshot WHERE snap_ts = ? AND {cond} ORDER BY source, rank"
        ),
        &[DbVal::text(ts)],
    )
    .await
}

/// 全部已有快照小时，倒序（最新在前）。
pub async fn snapshot_times(state: &AppState) -> AppResult<Vec<String>> {
    let sig = db::fetch_one(
        &state.db,
        "SELECT COUNT(*) AS n, COALESCE(MAX(snap_ts), '') AS m FROM hot_rank_snapshot",
        &[],
    )
    .await
    .ok()
    .flatten();
    let n = sig
        .as_ref()
        .and_then(|r| r.get("n"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let m = sig
        .as_ref()
        .and_then(|r| r.get("m"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let key = format!("api:hot_rank/snapshot_times:{n}:{m}");
    let bytes = state
        .cache
        .local_bytes(&key, 10, || async {
            let rows = db::fetch_all(
                &state.db,
                "SELECT DISTINCT snap_ts FROM hot_rank_snapshot ORDER BY snap_ts DESC",
                &[],
            )
            .await?;
            let times: Vec<String> = rows
                .into_iter()
                .filter_map(|r| r.get("snap_ts").and_then(Value::as_str).map(str::to_string))
                .collect();
            let raw = serde_json::to_vec(&times)
                .map_err(|e| crate::error::AppError::Other(e.to_string()))?;
            Ok(bytes::Bytes::from(raw))
        })
        .await?;
    serde_json::from_slice(&bytes).map_err(|e| crate::error::AppError::Other(e.to_string()))
}

/// 删除 keep_days 天之前的快照；`keep_days<=0` 视为不清理。
pub async fn prune(state: &AppState, keep_days: i64, dry_run: bool) -> AppResult<Value> {
    if keep_days <= 0 {
        return Ok(
            serde_json::json!({"deleted": 0, "keep_days": keep_days, "cutoff": null, "dry_run": dry_run}),
        );
    }
    let cutoff = (crate::time::now_cn() - chrono::Duration::days(keep_days))
        .format("%Y%m%d%H%M")
        .to_string();
    let n = db::count(
        &state.db,
        "SELECT COUNT(*) FROM hot_rank_snapshot WHERE snap_ts < ?",
        &[DbVal::text(&cutoff)],
    )
    .await?;
    if !dry_run && n > 0 {
        db::execute(
            &state.db,
            "DELETE FROM hot_rank_snapshot WHERE snap_ts < ?",
            &[DbVal::text(&cutoff)],
        )
        .await?;
    }
    Ok(
        serde_json::json!({"deleted": n, "keep_days": keep_days, "cutoff": cutoff, "dry_run": dry_run}),
    )
}

/// 某只股票在指定小时区间内的名次/热度轨迹。
pub async fn trend(
    state: &AppState,
    code: &str,
    source: &str,
    start: &str,
    end: &str,
) -> AppResult<Vec<RowMap>> {
    if crate::codes::is_bj_code(code) {
        return Ok(Vec::new());
    }
    db::fetch_all(
        &state.db,
        "SELECT * FROM hot_rank_snapshot WHERE code = ? AND source = ? AND snap_ts BETWEEN ? AND ? ORDER BY snap_ts",
        &[DbVal::text(code), DbVal::text(source), DbVal::text(start), DbVal::text(end)],
    )
    .await
}

/// 小时区间的全部快照（可选按平台过滤），按 snap_ts, source, rank 排序。
pub async fn range(
    state: &AppState,
    start: &str,
    end: &str,
    source: Option<&str>,
) -> AppResult<Vec<RowMap>> {
    let cond = crate::codes::non_bj_sql_condition("code");
    match source {
        Some(src) => {
            db::fetch_all(
                &state.db,
                &format!("SELECT * FROM hot_rank_snapshot WHERE snap_ts BETWEEN ? AND ? AND source = ? AND {cond} ORDER BY snap_ts, source, rank"),
                &[DbVal::text(start), DbVal::text(end), DbVal::text(src)],
            )
            .await
        }
        None => {
            db::fetch_all(
                &state.db,
                &format!("SELECT * FROM hot_rank_snapshot WHERE snap_ts BETWEEN ? AND ? AND {cond} ORDER BY snap_ts, source, rank"),
                &[DbVal::text(start), DbVal::text(end)],
            )
            .await
        }
    }
}

/// 比指定小时更早的最近一个已有快照小时。
pub async fn prev_ts(state: &AppState, ts: &str) -> AppResult<Option<String>> {
    db::fetch_scalar_str(
        &state.db,
        "SELECT MAX(snap_ts) FROM hot_rank_snapshot WHERE snap_ts < ?",
        &[DbVal::text(ts)],
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn temp_state(tag: &str) -> (std::path::PathBuf, AppState) {
        let dir = std::env::temp_dir().join(format!(
            "oneday-hot-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let url = format!("sqlite://{}?mode=rwc", dir.join("stock.db").display());
        let cfg = crate::config::Config::for_test(&dir, url);
        let state = AppState::new(cfg).await.expect("test state");
        (dir, state)
    }

    fn snap_row(code: &str) -> RowMap {
        RowMap::from_iter([
            ("snap_ts".to_string(), json!("202612291000")),
            ("source".to_string(), json!("ths")),
            ("code".to_string(), json!(code)),
            ("rank".to_string(), json!(1)),
            ("name".to_string(), json!("x")),
            ("rate".to_string(), json!("1")),
            ("rank_chg".to_string(), json!(0)),
            ("hot_rank_chg".to_string(), json!(0)),
        ])
    }

    #[tokio::test]
    async fn hot_rank_filters_bj_on_write_and_read() {
        let (dir, st) = temp_state("bj").await;
        let saved = save_snapshot(&st, &[snap_row("920001"), snap_row("600000")])
            .await
            .unwrap();
        assert_eq!(saved, 1);
        // 旧库脏行直接写入，读取也必须过滤
        db::upsert_many(
            &st.db,
            "hot_rank_snapshot",
            &[snap_row("830799")],
            &["snap_ts", "source", "code"],
        )
        .await
        .unwrap();
        let rows = get_snapshot(&st, "202612291000").await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["code"], "600000");
        let rows = range(&st, "202612290000", "202612292359", Some("ths"))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(trend(&st, "830799", "ths", "202612290000", "202612292359")
            .await
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
