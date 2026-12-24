//! 核心数据访问层（对齐原 `app/data/store.py` 的通用查询函数）。
//!
//! 各业务模块可复用这里的函数，也可按需写 SQL；所有返回行均为
//! `serde_json::Map`，字段名/类型与 Python dict 语义对齐。
use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::time;

pub fn pool_table(pool: &str) -> &'static str {
    match pool {
        "limit_up" => "limit_up_pool",
        "break" => "break_pool",
        "limit_down" => "limit_down_pool",
        _ => "limit_up_pool",
    }
}

pub async fn pool_exists(pool: &SqlitePool, kind: &str, date_: &str) -> AppResult<bool> {
    let table = pool_table(kind);
    let n = db::count(
        pool,
        &format!("SELECT COUNT(*) FROM {table} WHERE date = ?"),
        &[DbVal::text(date_)],
    )
    .await?;
    Ok(n > 0)
}

pub async fn get_pool(
    pool: &SqlitePool,
    kind: &str,
    start: &str,
    end: &str,
) -> AppResult<Vec<RowMap>> {
    let table = pool_table(kind);
    db::fetch_all(
        pool,
        &format!("SELECT * FROM {table} WHERE date BETWEEN ? AND ? ORDER BY date, code"),
        &[DbVal::text(start), DbVal::text(end)],
    )
    .await
}

pub async fn get_pool_dates(pool: &SqlitePool, kind: &str) -> AppResult<Vec<String>> {
    let table = pool_table(kind);
    let rows = db::fetch_all(
        pool,
        &format!("SELECT DISTINCT date FROM {table} ORDER BY date"),
        &[],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

pub async fn get_kline(
    pool: &SqlitePool,
    code: &str,
    start: &str,
    end: &str,
) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        pool,
        "SELECT * FROM daily_kline WHERE code = ? AND date BETWEEN ? AND ? ORDER BY date",
        &[DbVal::text(code), DbVal::text(start), DbVal::text(end)],
    )
    .await
}

pub async fn get_kline_last_date(pool: &SqlitePool, code: &str) -> AppResult<Option<String>> {
    db::fetch_scalar_str(
        pool,
        "SELECT date FROM daily_kline WHERE code = ? ORDER BY date DESC LIMIT 1",
        &[DbVal::text(code)],
    )
    .await
}

pub async fn get_kline_last_before(
    pool: &SqlitePool,
    code: &str,
    end: &str,
) -> AppResult<Option<String>> {
    db::fetch_scalar_str(
        pool,
        "SELECT date FROM daily_kline WHERE code = ? AND date <= ? ORDER BY date DESC LIMIT 1",
        &[DbVal::text(code), DbVal::text(end)],
    )
    .await
}

pub async fn delete_kline_year(pool: &SqlitePool, year: i32) -> AppResult<u64> {
    let y = year.to_string();
    let n = db::execute(
        pool,
        "DELETE FROM daily_kline WHERE date >= ? AND date <= ?",
        &[
            DbVal::text(format!("{y}0101")),
            DbVal::text(format!("{y}1231")),
        ],
    )
    .await?;
    let _ = db::refresh_kline_year_stat(pool).await;
    Ok(n)
}

pub async fn get_kline_dates(pool: &SqlitePool, limit: Option<i64>) -> AppResult<Vec<String>> {
    match limit {
        None => {
            let rows = db::fetch_all(
                pool,
                "SELECT DISTINCT date FROM daily_kline ORDER BY date",
                &[],
            )
            .await?;
            Ok(rows
                .into_iter()
                .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
                .collect())
        }
        Some(n) => {
            let rows = db::fetch_all(
                pool,
                "SELECT DISTINCT date FROM daily_kline ORDER BY date DESC LIMIT ?",
                &[DbVal::int(n)],
            )
            .await?;
            let mut out: Vec<String> = rows
                .into_iter()
                .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
                .collect();
            out.reverse();
            Ok(out)
        }
    }
}

pub async fn save_market_amount(
    pool: &SqlitePool,
    d: &str,
    sh: Option<f64>,
    sz: Option<f64>,
) -> AppResult<()> {
    let total = match (sh, sz) {
        (Some(a), Some(b)) => Some(crate::modules::common::py_round(a + b, 2)),
        _ => None,
    };
    let mut row = RowMap::new();
    row.insert("date".into(), json!(d));
    row.insert("sh_amount".into(), json!(sh));
    row.insert("sz_amount".into(), json!(sz));
    row.insert("total_amount".into(), json!(total));
    db::upsert_row(pool, "market_amount", &row, &["date"]).await
}

pub async fn get_market_amount(
    pool: &SqlitePool,
    start: &str,
    end: &str,
) -> AppResult<std::collections::BTreeMap<String, RowMap>> {
    let rows = db::fetch_all(
        pool,
        "SELECT * FROM market_amount WHERE date BETWEEN ? AND ? ORDER BY date",
        &[DbVal::text(start), DbVal::text(end)],
    )
    .await?;
    let mut out = std::collections::BTreeMap::new();
    for r in rows {
        if let Some(d) = r.get("date").and_then(Value::as_str) {
            out.insert(d.to_string(), r);
        }
    }
    Ok(out)
}

/// 全部历史“有数据”交易日（升序，来自 limit_up_pool）
pub async fn trading_dates(pool: &SqlitePool) -> AppResult<Vec<String>> {
    let rows = db::fetch_all(
        pool,
        "SELECT DISTINCT date FROM limit_up_pool ORDER BY date",
        &[],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

pub async fn is_trading_day(pool: &SqlitePool, date_: &str) -> AppResult<Option<bool>> {
    let v = db::fetch_scalar_i64(
        pool,
        "SELECT is_open FROM trade_calendar WHERE cal_date = ?",
        &[DbVal::text(date_)],
    )
    .await?;
    Ok(v.map(|x| x == 1))
}

pub async fn trading_days_between(
    pool: &SqlitePool,
    start: &str,
    end: &str,
) -> AppResult<Vec<String>> {
    if start.is_empty() || end.is_empty() || start >= end {
        return Ok(vec![]);
    }
    let rows = db::fetch_all(
        pool,
        "SELECT cal_date FROM trade_calendar WHERE cal_date > ? AND cal_date < ? AND is_open = 1 ORDER BY cal_date",
        &[DbVal::text(start), DbVal::text(end)],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            r.get("cal_date")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect())
}

pub async fn prev_trading_day(pool: &SqlitePool, date_: &str) -> AppResult<Option<String>> {
    if date_.is_empty() {
        return Ok(None);
    }
    db::fetch_scalar_str(
        pool,
        "SELECT MAX(cal_date) FROM trade_calendar WHERE cal_date < ? AND is_open = 1",
        &[DbVal::text(date_)],
    )
    .await
}

pub async fn recent_trading_days(pool: &SqlitePool, end: &str, n: i64) -> AppResult<Vec<String>> {
    if end.is_empty() || n <= 0 {
        return Ok(vec![]);
    }
    let rows = db::fetch_all(
        pool,
        "SELECT cal_date FROM trade_calendar WHERE cal_date <= ? AND is_open = 1 ORDER BY cal_date DESC LIMIT ?",
        &[DbVal::text(end), DbVal::int(n)],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            r.get("cal_date")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect())
}

pub async fn get_calendar_year(pool: &SqlitePool, year: i32) -> AppResult<Vec<String>> {
    let rows = db::fetch_all(
        pool,
        "SELECT cal_date FROM trade_calendar WHERE cal_date LIKE ? AND is_open = 1 ORDER BY cal_date",
        &[DbVal::text(format!("{year}%"))],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            r.get("cal_date")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect())
}

pub async fn calendar_year_exists(pool: &SqlitePool, year: i32) -> AppResult<bool> {
    let n = db::count(
        pool,
        "SELECT COUNT(*) FROM trade_calendar WHERE cal_date LIKE ?",
        &[DbVal::text(format!("{year}%"))],
    )
    .await?;
    Ok(n > 0)
}

pub async fn save_trade_calendar(
    pool: &SqlitePool,
    dates: &[String],
    is_open: i64,
) -> AppResult<usize> {
    if dates.is_empty() {
        return Ok(0);
    }
    let mut uniq: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for d in dates {
        if seen.insert(d.clone()) {
            uniq.push(d.clone());
        }
    }
    let existing = db::fetch_all(pool, "SELECT cal_date, is_open FROM trade_calendar", &[]).await?;
    let mut cur: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for r in existing {
        if let Some(k) = r.get("cal_date").and_then(Value::as_str) {
            cur.insert(
                k.to_string(),
                r.get("is_open").and_then(Value::as_i64).unwrap_or(0),
            );
        }
    }
    let mut tx = pool.begin().await?;
    let mut changed = 0usize;
    for d in &uniq {
        if cur.get(d).copied() == Some(is_open) {
            continue;
        }
        sqlx::query("INSERT INTO trade_calendar (cal_date, is_open) VALUES (?, ?) ON CONFLICT(cal_date) DO UPDATE SET is_open = excluded.is_open")
            .bind(d)
            .bind(is_open)
            .execute(&mut *tx)
            .await?;
        changed += 1;
    }
    tx.commit().await?;
    Ok(changed)
}

/// 未来 days 个自然日内最近的节假日连续休市天数
pub async fn holiday_length_within(
    pool: &SqlitePool,
    days: i64,
    from_date: &str,
) -> AppResult<i64> {
    let Some(start) = time::parse_ymd(from_date) else {
        return Ok(0);
    };
    for i in 1..=days {
        let d = start + chrono::Duration::days(i);
        if d.weekday().num_days_from_monday() >= 5 {
            continue;
        }
        let ds = time::fmt_ymd(&d);
        let row = db::fetch_scalar_i64(
            pool,
            "SELECT is_open FROM trade_calendar WHERE cal_date = ?",
            &[DbVal::text(&ds)],
        )
        .await?;
        if row.is_none() || row == Some(1) {
            continue;
        }
        let mut length = 0i64;
        let mut cur = d;
        loop {
            let cd = time::fmt_ymd(&cur);
            let r = db::fetch_scalar_i64(
                pool,
                "SELECT is_open FROM trade_calendar WHERE cal_date = ?",
                &[DbVal::text(&cd)],
            )
            .await?;
            if r.is_none() || r == Some(1) {
                break;
            }
            length += 1;
            cur += chrono::Duration::days(1);
        }
        return Ok(length);
    }
    Ok(0)
}

pub async fn next_open_days(pool: &SqlitePool, date_: &str, n: i64) -> AppResult<Vec<String>> {
    if date_.is_empty() || n <= 0 {
        return Ok(vec![]);
    }
    let Some(mut cur) = time::parse_ymd(date_) else {
        return Ok(vec![]);
    };
    let mut out = Vec::new();
    for _ in 0..40 {
        cur += chrono::Duration::days(1);
        let ds = time::fmt_ymd(&cur);
        match is_trading_day(pool, &ds).await? {
            None => break,
            Some(true) => {
                out.push(ds);
                if out.len() as i64 == n {
                    break;
                }
            }
            Some(false) => {}
        }
    }
    Ok(out)
}

use chrono::Datelike;

// ---------------------------------------------------------------- meta
pub async fn get_meta(pool: &SqlitePool, k: &str) -> AppResult<Option<String>> {
    db::get_meta(pool, k).await
}
pub async fn set_meta(pool: &SqlitePool, k: &str, v: &str) -> AppResult<()> {
    db::set_meta(pool, k, v).await
}

// ---------------------------------------------------------------- 涨跌停池保存
pub async fn save_pool(
    pool: &SqlitePool,
    table: &str,
    rows: &[RowMap],
    keys: &[&str],
) -> AppResult<usize> {
    db::upsert_many(pool, table, rows, keys).await
}

// ---------------------------------------------------------------- 快照
pub async fn snapshot_exists(pool: &SqlitePool, d: &str) -> AppResult<bool> {
    Ok(db::count(
        pool,
        "SELECT COUNT(*) FROM market_snapshot WHERE date = ?",
        &[DbVal::text(d)],
    )
    .await?
        > 0)
}

pub async fn get_snapshot(pool: &SqlitePool, d: &str) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        pool,
        "SELECT * FROM market_snapshot WHERE date = ? ORDER BY code",
        &[DbVal::text(d)],
    )
    .await
}

pub async fn get_snapshot_dates(pool: &SqlitePool) -> AppResult<Vec<String>> {
    let rows = db::fetch_all(
        pool,
        "SELECT DISTINCT date FROM market_snapshot ORDER BY date",
        &[],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

pub async fn latest_snapshot_by_codes(
    pool: &SqlitePool,
    codes: &[String],
) -> AppResult<std::collections::HashMap<String, RowMap>> {
    if codes.is_empty() {
        return Ok(Default::default());
    }
    let ph = vec!["?"; codes.len()].join(",");
    let binds: Vec<DbVal> = codes.iter().map(DbVal::text).collect();
    let rows = db::fetch_all(
        pool,
        &format!(
            "SELECT s.* FROM market_snapshot s JOIN (SELECT code, MAX(date) AS d FROM market_snapshot WHERE code IN ({ph}) GROUP BY code) m ON s.code = m.code AND s.date = m.d"
        ),
        &binds,
    )
    .await?;
    let mut out = std::collections::HashMap::new();
    for r in rows {
        if let Some(c) = r.get("code").and_then(Value::as_str) {
            out.insert(c.to_string(), r);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- 快照保存
pub async fn save_snapshot(pool: &SqlitePool, d: &str, rows: &[RowMap]) -> AppResult<usize> {
    let mut mapped = Vec::with_capacity(rows.len());
    for r in rows {
        let mut m = RowMap::new();
        m.insert("date".into(), json!(d));
        m.insert("code".into(), r.get("code").cloned().unwrap_or(Value::Null));
        for k in [
            "name",
            "price",
            "pct",
            "amount",
            "volume",
            "turnover",
            "float_mv",
            "total_mv",
            "amplitude",
        ] {
            m.insert(k.into(), r.get(k).cloned().unwrap_or(Value::Null));
        }
        mapped.push(m);
    }
    db::upsert_many(pool, "market_snapshot", &mapped, &["date", "code"]).await
}

/// 最近 N 日 kline 的收盘价序列（升序）
pub async fn recent_closes(pool: &SqlitePool, code: &str, n: i64) -> AppResult<Vec<f64>> {
    let rows = db::fetch_all(
        pool,
        "SELECT close FROM daily_kline WHERE code = ? ORDER BY date DESC LIMIT ?",
        &[DbVal::text(code), DbVal::int(n)],
    )
    .await?;
    let mut out: Vec<f64> = rows
        .into_iter()
        .filter_map(|r| r.get("close").and_then(Value::as_f64))
        .collect();
    out.reverse();
    Ok(out)
}

/// 与 `store.kline_recent_ma` 对齐：返回 `{ma5, ma10, ...}`
pub async fn kline_recent_ma(
    pool: &SqlitePool,
    code: &str,
    periods: &[usize],
) -> AppResult<RowMap> {
    let max_n = periods.iter().copied().max().unwrap_or(0) as i64;
    let closes = recent_closes(pool, code, max_n).await?;
    let mut out = RowMap::new();
    for &p in periods {
        let v = if closes.len() >= p && p > 0 {
            let s: f64 = closes[closes.len() - p..].iter().sum();
            Some(crate::modules::common::py_round(s / p as f64, 2))
        } else {
            None
        };
        out.insert(format!("ma{p}"), v.map(Value::from).unwrap_or(Value::Null));
    }
    Ok(out)
}

/// 涨跌幅：days 个交易日前收盘 → 最新收盘
pub async fn kline_recent_pct(pool: &SqlitePool, code: &str, days: &[usize]) -> AppResult<RowMap> {
    let max_n = days.iter().copied().max().unwrap_or(0) as i64 + 1;
    let closes = recent_closes(pool, code, max_n).await?;
    let mut out = RowMap::new();
    for &d in days {
        let v = if closes.len() > d && d > 0 {
            let cur = closes[closes.len() - 1];
            let base = closes[closes.len() - 1 - d];
            if base != 0.0 {
                Some(crate::modules::common::py_round(
                    (cur / base - 1.0) * 100.0,
                    2,
                ))
            } else {
                None
            }
        } else {
            None
        };
        out.insert(format!("pct{d}"), v.map(Value::from).unwrap_or(Value::Null));
    }
    Ok(out)
}

/// 本地无日 K 时的最小补抓（腾讯 fqkline 兜底源，对齐 `fetcher._tx_fqkline` + `ensure_kline`）。
///
/// 原实现主源为 akshare 腾讯历史行情，Rust 侧不可用，直接从同一域名的 fqkline 路径取数
/// （数据源差异见 NEEDS_CONFIRMATION Q-002）。写入 `daily_kline`，按 (code,date) 幂等。
pub async fn ensure_kline_tx(
    http: &reqwest::Client,
    pool: &SqlitePool,
    code: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> AppResult<usize> {
    let prefix = if code.starts_with('6') || code.starts_with('5') || code.starts_with('9') {
        "sh"
    } else if code.starts_with('4') || code.starts_with('8') || code.starts_with("92") {
        "bj"
    } else {
        "sz"
    };
    let key = format!("{prefix}{code}");
    let param = format!(
        "{key},day,{}, {},640,qfq",
        start.format("%Y-%m-%d"),
        end.format("%Y-%m-%d")
    );
    let v: Value = http
        .get("https://web.ifzq.gtimg.cn/appstock/app/fqkline/get")
        .query(&[("param", param)])
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await?
        .json()
        .await?;
    let node = v.get("data").and_then(|d| d.get(&key));
    let arr = node
        .and_then(|n| n.get("qfqday").or_else(|| n.get("day")))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut rows: Vec<RowMap> = Vec::new();
    for item in arr {
        let Some(a) = item.as_array() else { continue };
        if a.len() < 6 {
            continue;
        }
        let date = a[0].as_str().unwrap_or("").replace('-', "");
        if date.len() != 8 {
            continue;
        }
        let num = |i: usize| {
            a.get(i)
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f64>().ok())
        };
        rows.push(RowMap::from_iter([
            ("code".to_string(), Value::from(code)),
            ("date".to_string(), Value::from(date)),
            ("open".to_string(), num(1).into()),
            ("close".to_string(), num(2).into()),
            ("high".to_string(), num(3).into()),
            ("low".to_string(), num(4).into()),
            ("volume".to_string(), num(5).into()),
        ]));
    }
    let n = rows.len();
    if n > 0 {
        db::upsert_many(pool, "daily_kline", &rows, &["code", "date"]).await?;
    }
    Ok(n)
}

/// 股票池全量（对齐 `store.get_stock_list`：`SELECT * FROM stock_list`）。
pub async fn get_stock_list(pool: &SqlitePool) -> AppResult<Vec<RowMap>> {
    db::fetch_all(pool, "SELECT * FROM stock_list", &[]).await
}
