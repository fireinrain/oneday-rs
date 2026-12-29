//! 竞价数据访问（对齐 `app/data/store.py` 的竞价段与相关批量查询）。
use std::collections::HashMap;

use serde_json::{json, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

const CA_COLS: [&str; 13] = [
    "date",
    "code",
    "name",
    "price",
    "pre_close",
    "gap_pct",
    "vol",
    "amount",
    "float_mv",
    "free_float_mv",
    "turnover",
    "volume_ratio",
    "captured_at",
];

const CA_STAT_COLS: [&str; 7] = [
    "date",
    "count",
    "avg_gap",
    "gap_up",
    "gap_down",
    "total_amount",
    "total_vol",
];

/// 全部有日线的日期（升序）；`limit` 时取最近 N 个再升序返回。
pub async fn get_kline_dates(state: &AppState, limit: Option<i64>) -> AppResult<Vec<String>> {
    let rows = match limit {
        None => {
            db::fetch_all(
                &state.db,
                "SELECT DISTINCT date FROM daily_kline ORDER BY date",
                &[],
            )
            .await?
        }
        Some(n) => {
            db::fetch_all(
                &state.db,
                "SELECT DISTINCT date FROM daily_kline ORDER BY date DESC LIMIT ?",
                &[DbVal::Int(n)],
            )
            .await?
        }
    };
    let mut out: Vec<String> = rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect();
    if limit.is_some() {
        out.reverse();
    }
    Ok(out)
}

const KLINE_COLS: [&str; 8] = [
    "code", "date", "open", "high", "low", "close", "volume", "amount",
];

/// 批量取多只票的日线：`{code: [按日期升序的行]}`，按 400 一批。
pub async fn get_kline_series_many(
    state: &AppState,
    codes: &[String],
    start: &str,
    end: &str,
    cols: &[&str],
) -> AppResult<HashMap<String, Vec<RowMap>>> {
    let want: Vec<&str> = if cols.is_empty() {
        KLINE_COLS.to_vec()
    } else {
        cols.to_vec()
    };
    for c in &want {
        if !KLINE_COLS.contains(c) {
            return Err(AppError::Other(format!("非法列名 {c}")));
        }
    }
    if !want.contains(&"code") || !want.contains(&"date") {
        return Err(AppError::Other("cols 必须包含 code 与 date".into()));
    }
    crate::store::get_kline_series_many_adjust(&state.db, codes, start, end, &want, "qfq").await
}

/// 批量读行业名持久缓存：`{code: industry}`。
pub async fn get_stock_industry(
    state: &AppState,
    codes: &[String],
) -> AppResult<HashMap<String, String>> {
    let mut out = HashMap::new();
    for chunk in codes.chunks(500) {
        let ph = vec!["?"; chunk.len()].join(",");
        let binds: Vec<DbVal> = chunk.iter().map(DbVal::text).collect();
        let rows = db::fetch_all(
            &state.db,
            &format!("SELECT code, industry FROM stock_industry WHERE code IN ({ph})"),
            &binds,
        )
        .await?;
        for r in rows {
            if let (Some(c), Some(ind)) = (
                r.get("code").and_then(Value::as_str),
                r.get("industry")
                    .and_then(Value::as_str)
                    .filter(|x| !x.is_empty()),
            ) {
                out.insert(c.to_string(), ind.to_string());
            }
        }
    }
    Ok(out)
}

pub async fn save_call_auction_snapshot(state: &AppState, rows: &[RowMap]) -> AppResult<usize> {
    let clean: Vec<RowMap> = rows
        .iter()
        .filter(|r| {
            let has = |k: &str| {
                r.get(k)
                    .and_then(Value::as_str)
                    .map(|x| !x.is_empty())
                    .unwrap_or(false)
            };
            has("date")
                && has("code")
                && !crate::codes::is_bj_code(r.get("code").and_then(Value::as_str).unwrap_or(""))
        })
        .map(|r| {
            CA_COLS
                .iter()
                .map(|k| ((*k).to_string(), r.get(*k).cloned().unwrap_or(Value::Null)))
                .collect()
        })
        .collect();
    if clean.is_empty() {
        return Ok(0);
    }
    db::upsert_many(
        &state.db,
        "call_auction_snapshot",
        &clean,
        &["date", "code"],
    )
    .await?;
    Ok(clean.len())
}

pub async fn call_auction_dates(state: &AppState) -> AppResult<Vec<String>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT DISTINCT date FROM call_auction_snapshot ORDER BY date",
        &[],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

pub async fn call_auction_rows(state: &AppState, date: &str) -> AppResult<Vec<RowMap>> {
    let mut rows = db::fetch_all(
        &state.db,
        "SELECT * FROM call_auction_snapshot WHERE date = ?",
        &[DbVal::text(date)],
    )
    .await?;
    crate::codes::retain_non_bj_rows(&mut rows, &["code"]);
    Ok(rows)
}

/// 多日快照（环比/5 日均量用），只取需要的列。
pub async fn call_auction_rows_for_dates(
    state: &AppState,
    dates: &[String],
) -> AppResult<Vec<RowMap>> {
    let ds: Vec<&String> = dates
        .iter()
        .filter(|d| d.len() == 8 && d.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if ds.is_empty() {
        return Ok(Vec::new());
    }
    let ph = vec!["?"; ds.len()].join(",");
    let binds: Vec<DbVal> = ds.iter().map(|d| DbVal::text((*d).clone())).collect();
    let mut rows = db::fetch_all(
        &state.db,
        &format!(
            "SELECT date, code, gap_pct, vol, amount, volume_ratio FROM call_auction_snapshot WHERE date IN ({ph})"
        ),
        &binds,
    )
    .await?;
    crate::codes::retain_non_bj_rows(&mut rows, &["code"]);
    Ok(rows)
}

pub async fn save_call_auction_daily_stat(state: &AppState, rows: &[RowMap]) -> AppResult<usize> {
    let clean: Vec<RowMap> = rows
        .iter()
        .filter(|r| {
            r.get("date")
                .and_then(Value::as_str)
                .map(|d| !d.is_empty())
                .unwrap_or(false)
        })
        .map(|r| {
            CA_STAT_COLS
                .iter()
                .map(|k| ((*k).to_string(), r.get(*k).cloned().unwrap_or(Value::Null)))
                .collect()
        })
        .collect();
    if clean.is_empty() {
        return Ok(0);
    }
    db::upsert_many(&state.db, "call_auction_daily_stat", &clean, &["date"]).await?;
    Ok(clean.len())
}

pub async fn call_auction_daily_stat_dates(state: &AppState) -> AppResult<Vec<String>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT DISTINCT date FROM call_auction_daily_stat ORDER BY date",
        &[],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// 最近 N 个有汇总的交易日（升序）。
pub async fn call_auction_daily_stats(state: &AppState, limit: i64) -> AppResult<Vec<RowMap>> {
    let cap = limit.clamp(1, 500);
    let mut rows = db::fetch_all(
        &state.db,
        "SELECT date, count, avg_gap, gap_up, gap_down, total_amount, total_vol \
         FROM call_auction_daily_stat ORDER BY date DESC LIMIT ?",
        &[DbVal::Int(cap)],
    )
    .await?;
    rows.reverse();
    Ok(rows)
}

/// 从快照明细按日 GROUP BY 重算汇总，返回写入行数。
pub async fn rebuild_call_auction_daily_stats(
    state: &AppState,
    dates: &[String],
) -> AppResult<usize> {
    let ds: Vec<&String> = dates
        .iter()
        .filter(|d| d.len() == 8 && d.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let select_sql = "SELECT date, COUNT(*) AS n, AVG(gap_pct) AS avg_gap, \
        SUM(CASE WHEN gap_pct > 0 THEN 1 ELSE 0 END) AS gap_up, \
        SUM(CASE WHEN gap_pct < 0 THEN 1 ELSE 0 END) AS gap_down, \
        SUM(amount) AS total_amount, SUM(vol) AS total_vol FROM call_auction_snapshot";
    let mut out: Vec<RowMap> = Vec::new();
    let batches: Vec<Vec<&String>> = if ds.is_empty() {
        vec![Vec::new()]
    } else {
        ds.chunks(400).map(|c| c.to_vec()).collect()
    };
    for batch in batches {
        let (where_, binds): (String, Vec<DbVal>) = if batch.is_empty() {
            (String::new(), Vec::new())
        } else {
            let ph = vec!["?"; batch.len()].join(",");
            (
                format!(" WHERE date IN ({ph})"),
                batch.iter().map(|d| DbVal::text((*d).clone())).collect(),
            )
        };
        let rows = db::fetch_all(
            &state.db,
            &format!("{select_sql}{where_} GROUP BY date ORDER BY date"),
            &binds,
        )
        .await?;
        for r in rows {
            let num = |k: &str| match r.get(k) {
                Some(Value::Number(n)) => n.as_f64().filter(|x| x.is_finite()),
                _ => None,
            };
            let mut m = RowMap::new();
            m.insert("date".into(), r.get("date").cloned().unwrap_or(Value::Null));
            m.insert(
                "count".into(),
                json!(r.get("n").and_then(Value::as_i64).unwrap_or(0)),
            );
            m.insert(
                "avg_gap".into(),
                num("avg_gap")
                    .map(|v| json!(crate::modules::common::py_round(v, 3)))
                    .unwrap_or(Value::Null),
            );
            m.insert(
                "gap_up".into(),
                json!(r.get("gap_up").and_then(Value::as_i64).unwrap_or(0)),
            );
            m.insert(
                "gap_down".into(),
                json!(r.get("gap_down").and_then(Value::as_i64).unwrap_or(0)),
            );
            m.insert(
                "total_amount".into(),
                json!(num("total_amount")
                    .map(|v| crate::modules::common::py_round(v, 2))
                    .unwrap_or(0.0)),
            );
            m.insert(
                "total_vol".into(),
                json!(num("total_vol")
                    .map(|v| crate::modules::common::py_round(v, 2))
                    .unwrap_or(0.0)),
            );
            out.push(m);
        }
    }
    save_call_auction_daily_stat(state, &out).await
}

/// 按自然日保留最近 keep_days 天，同时清理按日汇总；返回删除的明细行数。
pub async fn prune_call_auction_snapshot(state: &AppState, keep_days: i64) -> AppResult<u64> {
    let cutoff = (crate::time::now_cn().date_naive() - chrono::Duration::days(keep_days))
        .format("%Y%m%d")
        .to_string();
    let mut tx = state.db.begin().await?;
    let res = sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM call_auction_snapshot WHERE date < ?",
    ))
    .bind(&cutoff)
    .execute(&mut *tx)
    .await?;
    let deleted = res.rows_affected();
    sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM call_auction_daily_stat WHERE date < ?",
    ))
    .bind(&cutoff)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(deleted)
}

/// 这些快照日出现过的全部代码（去重升序，过滤北交所），供历史验证一次批量取日 K。
pub async fn call_auction_codes_for_dates(
    state: &AppState,
    dates: &[String],
) -> AppResult<Vec<String>> {
    let ds: Vec<&String> = dates
        .iter()
        .filter(|d| d.len() == 8 && d.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if ds.is_empty() {
        return Ok(Vec::new());
    }
    let ph = vec!["?"; ds.len()].join(",");
    let binds: Vec<DbVal> = ds.iter().map(|d| DbVal::text((*d).clone())).collect();
    let rows = db::fetch_all(
        &state.db,
        &format!(
            "SELECT DISTINCT code FROM call_auction_snapshot WHERE date IN ({ph}) ORDER BY code"
        ),
        &binds,
    )
    .await?;
    let codes: Vec<String> = rows
        .into_iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    Ok(crate::codes::drop_bj_codes(codes))
}

/// 最近 N 个自然日内（含最新涨停日）出现过涨停的代码，去重升序。
///
/// 返回 `(最新涨停日, 窗口起始日, codes)`。窗口以 `limit_up_pool` 的最新日期为终点，
/// 不依赖系统时钟；北交所/空代码/重复代码经 `drop_bj_codes` 统一过滤。
pub async fn recent_limit_up_codes(
    state: &AppState,
    days: i64,
) -> AppResult<(String, String, Vec<String>)> {
    let n = days.max(1);
    let latest = db::fetch_scalar_str(&state.db, "SELECT MAX(date) FROM limit_up_pool", &[])
        .await?
        .unwrap_or_default();
    if latest.is_empty() {
        return Ok((String::new(), String::new(), Vec::new()));
    }
    let Ok(latest_date) = chrono::NaiveDate::parse_from_str(&latest, "%Y%m%d") else {
        return Ok((latest, String::new(), Vec::new()));
    };
    let start = crate::time::fmt_ymd(&(latest_date - chrono::Duration::days(n - 1)));
    let rows = db::fetch_all(
        &state.db,
        "SELECT DISTINCT code FROM limit_up_pool WHERE date >= ? AND date <= ? ORDER BY code",
        &[DbVal::text(start.clone()), DbVal::text(latest.clone())],
    )
    .await?;
    let codes: Vec<String> = rows
        .into_iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    Ok((latest, start, crate::codes::drop_bj_codes(codes)))
}

/// 某日快照原始行数（判定同日重抓数据是否变化）。
pub async fn call_auction_count_by_date(state: &AppState, date: &str) -> AppResult<i64> {
    if date.is_empty() {
        return Ok(0);
    }
    db::count(
        &state.db,
        "SELECT COUNT(*) FROM call_auction_snapshot WHERE date = ?",
        &[DbVal::text(date)],
    )
    .await
}

/// 读取某 max_dates 的历史验证持久化结果。
pub async fn get_call_auction_validation(
    state: &AppState,
    max_dates: i64,
) -> AppResult<Option<RowMap>> {
    db::fetch_one(
        &state.db,
        "SELECT max_dates, engine_version, computed_at, data_sig, payload \
         FROM call_auction_validation_cache WHERE max_dates = ?",
        &[DbVal::Int(max_dates)],
    )
    .await
}

/// upsert 历史验证结果；同一 max_dates 只留最新一份。
pub async fn save_call_auction_validation(
    state: &AppState,
    max_dates: i64,
    engine_version: i64,
    computed_at: &str,
    data_sig: &str,
    payload_json: &str,
) -> AppResult<()> {
    let mut row = RowMap::new();
    row.insert("max_dates".into(), json!(max_dates));
    row.insert("engine_version".into(), json!(engine_version));
    row.insert("computed_at".into(), json!(computed_at));
    row.insert("data_sig".into(), json!(data_sig));
    row.insert("payload".into(), json!(payload_json));
    db::upsert_row(
        &state.db,
        "call_auction_validation_cache",
        &row,
        &["max_dates"],
    )
    .await
}
