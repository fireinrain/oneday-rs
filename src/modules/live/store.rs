//! 昨日涨停表现的落库与统计（对齐 `app/data/store.py` 的 yesterday_zt_perf 段）。
use serde_json::Value;

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;

pub async fn yesterday_zt_perf_exists(state: &AppState, date: &str) -> AppResult<bool> {
    Ok(db::count(
        &state.db,
        "SELECT COUNT(*) FROM yesterday_zt_perf WHERE date = ?",
        &[DbVal::text(date)],
    )
    .await?
        > 0)
}

/// 昨涨停表现落库：按 (date, code) 主键 upsert，覆盖当日快照。
pub async fn save_yesterday_zt_perf(state: &AppState, rows: &[RowMap]) -> AppResult<usize> {
    let rows = crate::codes::drop_bj_rows(rows.to_vec(), &["code"]);
    if rows.is_empty() {
        return Ok(0);
    }
    db::upsert_many(&state.db, "yesterday_zt_perf", &rows, &["date", "code"]).await?;
    Ok(rows.len())
}

/// 读取某日（表现日）昨涨停明细。
pub async fn get_yesterday_zt_perf(state: &AppState, date: &str) -> AppResult<Vec<RowMap>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT * FROM yesterday_zt_perf WHERE date = ? ORDER BY code",
        &[DbVal::text(date)],
    )
    .await?;
    Ok(crate::codes::drop_bj_rows(rows, &["code"]))
}

/// 最近 N 日按日聚合（时间正序）：红盘率/晋级率/高开率/平均振幅/平均涨幅/大面数。
pub async fn yesterday_zt_perf_stats(state: &AppState, days: i64) -> AppResult<Vec<RowMap>> {
    let cond = crate::codes::non_bj_sql_condition("code");
    let mut rows = db::fetch_all(
        &state.db,
        &format!(
            "SELECT date, COUNT(*) AS n, \
             ROUND(AVG(CASE WHEN change_pct > 0 THEN 1.0 ELSE 0 END) * 100, 1) AS red_pct, \
             ROUND(AVG(CASE WHEN change_pct >= 9.8 THEN 1.0 ELSE 0 END) * 100, 1) AS promote_pct, \
             ROUND(AVG(CASE WHEN open_ratio > 0 THEN 1.0 ELSE 0 END) * 100, 1) AS gap_pct, \
             ROUND(AVG(amplitude), 2) AS avg_amp, \
             ROUND(AVG(change_pct), 2) AS avg_pct, \
             SUM(CASE WHEN change_pct <= -5 THEN 1 ELSE 0 END) AS big_loss \
             FROM yesterday_zt_perf WHERE {cond} GROUP BY date ORDER BY date DESC LIMIT ?"
        ),
        &[DbVal::Int(days)],
    )
    .await?;
    rows.reverse();
    Ok(rows)
}

/// 供测试：把东财原始行转换成可落库的 RowMap 时保留的列。
pub const COLS: [&str; 14] = [
    "date",
    "code",
    "name",
    "price",
    "zt_price",
    "change_pct",
    "amount",
    "turnover_rate",
    "amplitude",
    "open_ratio",
    "yesterday_cont",
    "sector",
    "zt_days",
    "zt_count",
];

/// 给抓取到的明细补上 `date` 并只保留落库列。
pub fn to_rows(date: &str, items: &[Value]) -> Vec<RowMap> {
    items
        .iter()
        .filter_map(|it| it.as_object())
        .filter(|o| {
            !o.get("code")
                .map(crate::codes::is_bj_value)
                .unwrap_or(false)
        })
        .map(|o| {
            let mut r = RowMap::new();
            r.insert("date".into(), Value::from(date));
            for k in COLS.iter().skip(1) {
                r.insert((*k).to_string(), o.get(*k).cloned().unwrap_or(Value::Null));
            }
            r
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn temp_state(tag: &str) -> (std::path::PathBuf, AppState) {
        let dir = std::env::temp_dir().join(format!(
            "oneday-live-{tag}-{}-{}",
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

    fn row(code: &str, pct: f64) -> RowMap {
        RowMap::from_iter([
            ("date".to_string(), json!("20240102")),
            ("code".to_string(), json!(code)),
            ("change_pct".to_string(), json!(pct)),
            ("amplitude".to_string(), json!(1.0)),
            ("open_ratio".to_string(), json!(0.0)),
        ])
    }

    #[tokio::test]
    async fn yesterday_zt_filters_bj_on_write_read_and_stats() {
        let (dir, st) = temp_state("bj").await;
        let saved = save_yesterday_zt_perf(&st, &[row("830799", 5.0), row("600000", -6.0)])
            .await
            .unwrap();
        assert_eq!(saved, 1);
        // 直接塞入一条旧库脏行，读路径与统计也必须剔除
        db::upsert_many(
            &st.db,
            "yesterday_zt_perf",
            &[row("430047", 5.0)],
            &["date", "code"],
        )
        .await
        .unwrap();
        let got = get_yesterday_zt_perf(&st, "20240102").await.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["code"], "600000");
        let stats = yesterday_zt_perf_stats(&st, 10).await.unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0]["n"], 1);
        assert_eq!(stats[0]["big_loss"], 1);
        let rows = to_rows(
            "20240102",
            &[
                json!({"code": "920001", "name": "北交所"}),
                json!({"code": "600000", "name": "浦发"}),
            ],
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["code"], "600000");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
