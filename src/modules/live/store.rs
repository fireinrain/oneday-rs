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
    if rows.is_empty() {
        return Ok(0);
    }
    db::upsert_many(&state.db, "yesterday_zt_perf", rows, &["date", "code"]).await?;
    Ok(rows.len())
}

/// 读取某日（表现日）昨涨停明细。
pub async fn get_yesterday_zt_perf(state: &AppState, date: &str) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM yesterday_zt_perf WHERE date = ? ORDER BY code",
        &[DbVal::text(date)],
    )
    .await
}

/// 最近 N 日按日聚合（时间正序）：红盘率/晋级率/高开率/平均振幅/平均涨幅/大面数。
pub async fn yesterday_zt_perf_stats(state: &AppState, days: i64) -> AppResult<Vec<RowMap>> {
    let mut rows = db::fetch_all(
        &state.db,
        "SELECT date, COUNT(*) AS n, \
         ROUND(AVG(CASE WHEN change_pct > 0 THEN 1.0 ELSE 0 END) * 100, 1) AS red_pct, \
         ROUND(AVG(CASE WHEN change_pct >= 9.8 THEN 1.0 ELSE 0 END) * 100, 1) AS promote_pct, \
         ROUND(AVG(CASE WHEN open_ratio > 0 THEN 1.0 ELSE 0 END) * 100, 1) AS gap_pct, \
         ROUND(AVG(amplitude), 2) AS avg_amp, \
         ROUND(AVG(change_pct), 2) AS avg_pct, \
         SUM(CASE WHEN change_pct <= -5 THEN 1 ELSE 0 END) AS big_loss \
         FROM yesterday_zt_perf GROUP BY date ORDER BY date DESC LIMIT ?",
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
