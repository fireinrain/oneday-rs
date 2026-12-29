//! 核心数据访问层（对齐原 `app/data/store.py` 的通用查询函数）。
//!
//! 各业务模块可复用这里的函数，也可按需写 SQL；所有返回行均为
//! `serde_json::Map`，字段名/类型与 Python dict 语义对齐。
use serde_json::{json, Value};
use sqlx::AnyPool;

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

pub async fn pool_exists(pool: &AnyPool, kind: &str, date_: &str) -> AppResult<bool> {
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
    pool: &AnyPool,
    kind: &str,
    start: &str,
    end: &str,
) -> AppResult<Vec<RowMap>> {
    let table = pool_table(kind);
    let cond = crate::codes::non_bj_sql_condition("code");
    db::fetch_all(
        pool,
        &format!("SELECT * FROM {table} WHERE date BETWEEN ? AND ? AND {cond} ORDER BY date, code"),
        &[DbVal::text(start), DbVal::text(end)],
    )
    .await
}

pub async fn get_pool_dates(pool: &AnyPool, kind: &str) -> AppResult<Vec<String>> {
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
    pool: &AnyPool,
    code: &str,
    start: &str,
    end: &str,
) -> AppResult<Vec<RowMap>> {
    if crate::codes::is_bj_code(code) {
        return Ok(vec![]);
    }
    db::fetch_all(
        pool,
        "SELECT * FROM daily_kline WHERE code = ? AND date BETWEEN ? AND ? ORDER BY date",
        &[DbVal::text(code), DbVal::text(start), DbVal::text(end)],
    )
    .await
}

pub async fn get_kline_last_date(pool: &AnyPool, code: &str) -> AppResult<Option<String>> {
    if crate::codes::is_bj_code(code) {
        return Ok(None);
    }
    db::fetch_scalar_str(
        pool,
        "SELECT date FROM daily_kline WHERE code = ? ORDER BY date DESC LIMIT 1",
        &[DbVal::text(code)],
    )
    .await
}

pub async fn get_kline_last_before(
    pool: &AnyPool,
    code: &str,
    end: &str,
) -> AppResult<Option<String>> {
    if crate::codes::is_bj_code(code) {
        return Ok(None);
    }
    db::fetch_scalar_str(
        pool,
        "SELECT date FROM daily_kline WHERE code = ? AND date <= ? ORDER BY date DESC LIMIT 1",
        &[DbVal::text(code), DbVal::text(end)],
    )
    .await
}

pub async fn delete_kline_year(pool: &AnyPool, year: i32) -> AppResult<u64> {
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
    crate::modules::data_admin::invalidate_kline_cache();
    let _ = db::refresh_kline_year_stat(pool).await;
    Ok(n)
}

pub async fn get_kline_dates(pool: &AnyPool, limit: Option<i64>) -> AppResult<Vec<String>> {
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
    pool: &AnyPool,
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
    pool: &AnyPool,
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
pub async fn trading_dates(pool: &AnyPool) -> AppResult<Vec<String>> {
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

pub async fn is_trading_day(pool: &AnyPool, date_: &str) -> AppResult<Option<bool>> {
    let v = db::fetch_scalar_i64(
        pool,
        "SELECT is_open FROM trade_calendar WHERE cal_date = ?",
        &[DbVal::text(date_)],
    )
    .await?;
    Ok(v.map(|x| x == 1))
}

pub async fn trading_days_between(
    pool: &AnyPool,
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

pub async fn prev_trading_day(pool: &AnyPool, date_: &str) -> AppResult<Option<String>> {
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

pub async fn recent_trading_days(pool: &AnyPool, end: &str, n: i64) -> AppResult<Vec<String>> {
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

pub async fn get_calendar_year(pool: &AnyPool, year: i32) -> AppResult<Vec<String>> {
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

pub async fn calendar_year_exists(pool: &AnyPool, year: i32) -> AppResult<bool> {
    let n = db::count(
        pool,
        "SELECT COUNT(*) FROM trade_calendar WHERE cal_date LIKE ?",
        &[DbVal::text(format!("{year}%"))],
    )
    .await?;
    Ok(n > 0)
}

pub async fn save_trade_calendar(
    pool: &AnyPool,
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
        let sql = db::dialect_sql(&db::upsert_sql_for(
            db::dialect(),
            "trade_calendar",
            &["cal_date", "is_open"],
            &["cal_date"],
        ));
        sqlx::query(&sql)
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
pub async fn holiday_length_within(pool: &AnyPool, days: i64, from_date: &str) -> AppResult<i64> {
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

pub async fn next_open_days(pool: &AnyPool, date_: &str, n: i64) -> AppResult<Vec<String>> {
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
pub async fn get_meta(pool: &AnyPool, k: &str) -> AppResult<Option<String>> {
    db::get_meta(pool, k).await
}
pub async fn set_meta(pool: &AnyPool, k: &str, v: &str) -> AppResult<()> {
    db::set_meta(pool, k, v).await
}

// ---------------------------------------------------------------- 涨跌停池保存
pub async fn save_pool(
    pool: &AnyPool,
    table: &str,
    rows: &[RowMap],
    keys: &[&str],
) -> AppResult<usize> {
    let rows = crate::codes::drop_bj_rows(rows.to_vec(), &["code"]);
    if rows.is_empty() {
        return Ok(0);
    }
    db::upsert_many(pool, table, &rows, keys).await
}

// ---------------------------------------------------------------- 快照
pub async fn snapshot_exists(pool: &AnyPool, d: &str) -> AppResult<bool> {
    Ok(db::count(
        pool,
        "SELECT COUNT(*) FROM market_snapshot WHERE date = ?",
        &[DbVal::text(d)],
    )
    .await?
        > 0)
}

pub async fn get_snapshot(pool: &AnyPool, d: &str) -> AppResult<Vec<RowMap>> {
    let rows = db::fetch_all(
        pool,
        "SELECT * FROM market_snapshot WHERE date = ? ORDER BY code",
        &[DbVal::text(d)],
    )
    .await?;
    Ok(crate::codes::drop_bj_rows(rows, &["code"]))
}

pub async fn get_snapshot_dates(pool: &AnyPool) -> AppResult<Vec<String>> {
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
    pool: &AnyPool,
    codes: &[String],
) -> AppResult<std::collections::HashMap<String, RowMap>> {
    let codes: Vec<String> = crate::codes::drop_bj_codes(codes.iter().cloned());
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
pub async fn save_snapshot(pool: &AnyPool, d: &str, rows: &[RowMap]) -> AppResult<usize> {
    let rows = crate::codes::drop_bj_rows(rows.to_vec(), &["code"]);
    let mut mapped = Vec::with_capacity(rows.len());
    for r in &rows {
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

/// 最近 N 日 kline 的收盘价序列（升序，按复权因子换算为前复权；对齐源 `_recent_closes`）。
pub async fn recent_closes(pool: &AnyPool, code: &str, n: i64) -> AppResult<Vec<f64>> {
    if n <= 0 || crate::codes::is_bj_code(code) {
        return Ok(vec![]);
    }
    let rows = db::fetch_all(
        pool,
        "SELECT date, close FROM daily_kline WHERE code = ? AND close IS NOT NULL ORDER BY date DESC LIMIT ?",
        &[DbVal::text(code), DbVal::int(n)],
    )
    .await?;
    let series = load_factor_series(pool, &[code.to_string()])
        .await?
        .remove(code)
        .unwrap_or_default();
    let anchor = series.latest();
    let mut out: Vec<f64> = rows
        .into_iter()
        .filter_map(|r| {
            let d = r.get("date").and_then(Value::as_str).unwrap_or("");
            let c = r.get("close").and_then(Value::as_f64)?;
            Some(c * series.at(d) / anchor)
        })
        .collect();
    out.reverse();
    Ok(out)
}

/// 与 `store.kline_recent_ma` 对齐：返回 `{ma5, ma10, ...}`
pub async fn kline_recent_ma(pool: &AnyPool, code: &str, periods: &[usize]) -> AppResult<RowMap> {
    let max_n = periods.iter().copied().max().unwrap_or(0) as i64;
    let closes = recent_closes(pool, code, max_n).await?;
    let mut out = RowMap::new();
    for &p in periods {
        let v = if closes.len() >= p && p > 0 {
            let s: f64 = crate::modules::strategy::factors::py_sum_f64(
                closes[closes.len() - p..].iter().copied(),
            );
            Some(crate::modules::common::py_round(s / p as f64, 3))
        } else {
            None
        };
        out.insert(format!("ma{p}"), v.map(Value::from).unwrap_or(Value::Null));
    }
    Ok(out)
}

/// 涨跌幅：days 个交易日前收盘 → 最新收盘
pub async fn kline_recent_pct(pool: &AnyPool, code: &str, days: &[usize]) -> AppResult<RowMap> {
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
        out.insert(
            format!("pct_{d}"),
            v.map(Value::from).unwrap_or(Value::Null),
        );
    }
    Ok(out)
}

/// 一次读取同时算 MA 与区间涨幅（对齐 `store.kline_recent_ma_pct`）。
pub async fn kline_recent_ma_pct(
    pool: &AnyPool,
    code: &str,
    periods: &[usize],
    days: &[usize],
) -> AppResult<(RowMap, RowMap)> {
    let need = periods
        .iter()
        .copied()
        .max()
        .unwrap_or(0)
        .max(days.iter().copied().max().unwrap_or(0) + 1) as i64;
    let closes = recent_closes(pool, code, need).await?;
    let mut ma = RowMap::new();
    for &p in periods {
        let v = if p > 0 && closes.len() >= p {
            Some(crate::modules::common::py_round(
                crate::modules::strategy::factors::py_sum_f64(
                    closes[closes.len() - p..].iter().copied(),
                ) / p as f64,
                3,
            ))
        } else {
            None
        };
        ma.insert(format!("ma{p}"), v.map(Value::from).unwrap_or(Value::Null));
    }
    let mut pct = RowMap::new();
    for &d in days {
        let v = if d > 0 && closes.len() > d {
            let last = closes[closes.len() - 1];
            let prev = closes[closes.len() - 1 - d];
            if prev != 0.0 {
                Some(crate::modules::common::py_round(
                    (last - prev) / prev * 100.0,
                    2,
                ))
            } else {
                None
            }
        } else {
            None
        };
        pct.insert(
            format!("pct_{d}"),
            v.map(Value::from).unwrap_or(Value::Null),
        );
    }
    Ok((ma, pct))
}

/// 本地无日 K 时的最小补抓（腾讯 `newfqkline` 主源，兼容旧 `fqkline` 响应；对齐 `fetcher` + `ensure_kline`）。
///
/// 原实现主源为 akshare 腾讯历史行情，Rust 侧不可用，直接从同一域名的 fqkline 路径取数
/// （数据源差异见 NEEDS_CONFIRMATION Q-002）。写入 `daily_kline`，按 (code,date) 幂等。
pub async fn fetch_kline_tx_rows(
    http: &reqwest::Client,
    code: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> AppResult<Vec<RowMap>> {
    if crate::codes::is_bj_code(code) {
        return Ok(vec![]);
    }
    let key = tx_market_key(code);
    let tx_url = std::env::var("TENCENT_KLINE_URL")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            "https://proxy.finance.qq.com/ifzqgtimg/appstock/app/newfqkline/get".to_string()
        });
    fetch_kline_tx_rows_url(http, &tx_url, &key, code, start, end).await
}

/// 腾讯日线（对齐 Python `_tx_kline` → akshare `stock_zh_a_hist_tx` + `_normalize_volume`）。
///
/// 新接口 `newfqkline` 每行字段：`[date, open, close, high, low, volume, {}, turnover, amount]`，
/// 其中 `turnover` 为百分比、`amount` 单位为万元、`volume` 单位可能是手或股。
/// 与 Python 一致：`turnover /= 100`、`amount *= 10000`，并按最新行
/// `amount / (volume * close)` 判定成交量量纲（约 100 为手 → ×100 转股，约 1 已为股）。
/// 响应会返回最近 640 根（可能早于请求 start），因此按 `[start, end]` 过滤。
async fn fetch_kline_tx_rows_url(
    http: &reqwest::Client,
    tx_url: &str,
    key: &str,
    code: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> AppResult<Vec<RowMap>> {
    let param = format!(
        "{key},day,{},{},640,",
        start.format("%Y-%m-%d"),
        end.format("%Y-%m-%d")
    );
    let v: Value = http
        .get(tx_url)
        .query(&[("param", param)])
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await?
        .json()
        .await?;
    let node = v.get("data").and_then(|d| d.get(key));
    let arr = node
        .and_then(|n| {
            n.get("day")
                .or_else(|| n.get("qfqday"))
                .or_else(|| n.get("hfqday"))
        })
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let start_s = start.format("%Y%m%d").to_string();
    let end_s = end.format("%Y%m%d").to_string();
    let num_at = |a: &[Value], i: usize| -> Option<f64> {
        match a.get(i)? {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    None
                } else {
                    t.parse::<f64>().ok()
                }
            }
            _ => None,
        }
    };
    let mut rows: Vec<RowMap> = Vec::new();
    for item in arr {
        let Some(a) = item.as_array() else { continue };
        if a.len() < 6 {
            continue;
        }
        let date = a[0].as_str().unwrap_or("").replace('-', "");
        if date.len() != 8 || date < start_s || date > end_s {
            continue;
        }
        let (Some(open), Some(close), Some(high), Some(low), Some(volume)) = (
            num_at(a, 1),
            num_at(a, 2),
            num_at(a, 3),
            num_at(a, 4),
            num_at(a, 5),
        ) else {
            continue;
        };
        let mut row = RowMap::from_iter([
            ("code".to_string(), Value::from(code)),
            ("date".to_string(), Value::from(date)),
            ("open".to_string(), Value::from(open)),
            ("close".to_string(), Value::from(close)),
            ("high".to_string(), Value::from(high)),
            ("low".to_string(), Value::from(low)),
            ("volume".to_string(), Value::from(volume)),
        ]);
        // 新接口字段 7=换手率(%)、8=成交额(万元)；旧 fqkline 只有 6 列，保持缺省不写。
        if a.len() > 7 {
            if let Some(t) = num_at(a, 7) {
                row.insert("turnover".to_string(), Value::from(t / 100.0));
            }
        }
        if a.len() > 8 {
            if let Some(amt) = num_at(a, 8) {
                row.insert("amount".to_string(), Value::from(amt * 10000.0));
            }
        }
        rows.push(row);
    }
    rows.sort_by(|x, y| {
        let dx = x.get("date").and_then(Value::as_str).unwrap_or("");
        let dy = y.get("date").and_then(Value::as_str).unwrap_or("");
        dx.cmp(dy)
    });
    rows.dedup_by(|a, b| {
        a.get("date").and_then(Value::as_str) == b.get("date").and_then(Value::as_str)
    });
    // 对齐 Python `_normalize_volume`：最新一行 amount/(volume*close) 约 100 → 手，×100 转股；
    // 无 amount（旧 fqkline）按约定视为手。
    let mult = match rows.last() {
        Some(row) => {
            let amt = row.get("amount").and_then(Value::as_f64);
            let vol = row.get("volume").and_then(Value::as_f64).unwrap_or(0.0);
            let price = row.get("close").and_then(Value::as_f64).unwrap_or(0.0) * vol;
            match amt {
                Some(a) if a != 0.0 && price != 0.0 => {
                    if a / price >= 50.0 {
                        100.0
                    } else {
                        1.0
                    }
                }
                _ => 100.0,
            }
        }
        None => 100.0,
    };
    if mult != 1.0 {
        for row in rows.iter_mut() {
            if let Some(v) = row.get("volume").and_then(Value::as_f64) {
                row.insert("volume".to_string(), Value::from(v * mult));
            }
        }
    }
    Ok(rows)
}

fn tx_market_key(code: &str) -> String {
    let prefix = if code.starts_with('6') || code.starts_with('5') || code.starts_with('9') {
        "sh"
    } else {
        "sz"
    };
    format!("{prefix}{code}")
}

#[allow(clippy::too_many_arguments)]
async fn fetch_kline_chain(
    http: &reqwest::Client,
    ths: Option<&hithink_finance_rs::AsyncClient>,
    tdx_cfg: Option<&crate::tdx::TdxConfig>,
    code: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
    tx_url_override: Option<&str>,
    tdx_override: Option<Vec<RowMap>>,
) -> AppResult<(Vec<RowMap>, &'static str)> {
    if crate::codes::is_bj_code(code) {
        return Ok((Vec::new(), "none"));
    }
    let tx_result = match tx_url_override {
        Some(url) => {
            fetch_kline_tx_rows_url(http, url, &tx_market_key(code), code, start, end).await
        }
        None => fetch_kline_tx_rows(http, code, start, end).await,
    };
    let mut tx_err = None;
    let mut rows = match tx_result {
        Ok(r) => r,
        Err(e) => {
            tx_err = Some(e);
            Vec::new()
        }
    };
    let mut source = "tencent";
    if rows.is_empty() {
        if let Some(client) = ths {
            match crate::thsdsource::fetch_klines(client, code, start, end).await {
                Ok(got) if !got.is_empty() => {
                    rows = got;
                    source = "hithink";
                    tracing::info!(
                        "kline 切换同花顺 Fuyao {code} {}~{}：{} 行",
                        start.format("%Y%m%d"),
                        end.format("%Y%m%d"),
                        rows.len()
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    let msg: String = e.chars().take(160).collect();
                    tracing::warn!(
                        "kline 同花顺 Fuyao 兜底失败 {code} {}~{}：{msg}",
                        start.format("%Y%m%d"),
                        end.format("%Y%m%d")
                    );
                }
            }
        }
    }
    if rows.is_empty() {
        let tdx_result: Result<Vec<RowMap>, String> = if let Some(ov) = tdx_override {
            Ok(ov)
        } else if let Some(cfg) = tdx_cfg.filter(|c| c.enabled) {
            crate::tdx::fetch_kline_tdx(cfg, code, start, end).await
        } else {
            Ok(Vec::new())
        };
        match tdx_result {
            Ok(got) if !got.is_empty() => {
                rows = got;
                source = "rustdx";
                tracing::info!(
                    "kline 切换通达信 rustdx-complete {code} {}~{}：{} 行",
                    start.format("%Y%m%d"),
                    end.format("%Y%m%d"),
                    rows.len()
                );
            }
            Ok(_) => {}
            Err(e) => {
                let msg: String = e.chars().take(160).collect();
                tracing::warn!(
                    "kline 通达信 rustdx-complete 兜底失败 {code} {}~{}：{msg}",
                    start.format("%Y%m%d"),
                    end.format("%Y%m%d")
                );
            }
        }
    }
    if rows.is_empty() {
        if let Some(e) = tx_err {
            return Err(e);
        }
    }
    Ok((rows, source))
}

/// 按源链抓取日 K（不落库）：腾讯 newfqkline → 同花顺 Fuyao → 通达信 rustdx-complete。
/// 供自动价格迁移等只需要行数据的路径复用；语义与 `ensure_kline_tx` 一致。
pub async fn fetch_kline_fallback_rows(
    http: &reqwest::Client,
    ths: Option<&hithink_finance_rs::AsyncClient>,
    tdx_cfg: Option<&crate::tdx::TdxConfig>,
    code: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> AppResult<Vec<RowMap>> {
    let (rows, _source) =
        fetch_kline_chain(http, ths, tdx_cfg, code, start, end, None, None).await?;
    Ok(rows)
}

pub async fn ensure_kline_tx(
    http: &reqwest::Client,
    pool: &AnyPool,
    ths: Option<&hithink_finance_rs::AsyncClient>,
    tdx: Option<&crate::tdx::TdxConfig>,
    code: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> AppResult<usize> {
    ensure_kline_impl(http, pool, ths, tdx, code, start, end, None, None).await
}

#[cfg(test)]
pub(crate) async fn ensure_kline_with_tx_url(
    http: &reqwest::Client,
    pool: &AnyPool,
    ths: Option<&hithink_finance_rs::AsyncClient>,
    code: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
    tx_url: &str,
) -> AppResult<usize> {
    ensure_kline_impl(http, pool, ths, None, code, start, end, Some(tx_url), None).await
}

#[allow(clippy::too_many_arguments)]
async fn ensure_kline_impl(
    http: &reqwest::Client,
    pool: &AnyPool,
    ths: Option<&hithink_finance_rs::AsyncClient>,
    tdx: Option<&crate::tdx::TdxConfig>,
    code: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
    tx_url_override: Option<&str>,
    tdx_override: Option<Vec<RowMap>>,
) -> AppResult<usize> {
    let (rows, source) = fetch_kline_chain(
        http,
        ths,
        tdx,
        code,
        start,
        end,
        tx_url_override,
        tdx_override,
    )
    .await?;
    let n = rows.len();
    if n > 0 {
        save_daily_kline(pool, &rows).await?;
        if source != "tencent" {
            tracing::info!(
                "kline {source} 命中 {code} {}~{}：{n} 行",
                start.format("%Y%m%d"),
                end.format("%Y%m%d")
            );
        }
    }
    let today = crate::time::now_cn().format("%Y%m%d").to_string();
    let force = load_factor_series(pool, &[code.to_string()])
        .await
        .ok()
        .and_then(|m| m.get(code).map(|s| s.latest_date() == today))
        .unwrap_or(false);
    if let Err(e) = crate::factor::sync_adj_factor(http, pool, code, force).await {
        eprintln!(
            "[factor] ensure_kline 同步复权因子失败 {code}: {}",
            e.message()
        );
    }
    Ok(n)
}

/// 股票池全量（对齐 `store.get_stock_list`：`SELECT * FROM stock_list`）。
pub async fn get_stock_list(pool: &AnyPool) -> AppResult<Vec<RowMap>> {
    let rows = db::fetch_all(pool, "SELECT * FROM stock_list", &[]).await?;
    Ok(crate::codes::drop_bj_rows(rows, &["code"]))
}

// ================================================================ 复权因子与价格口径（对齐 app/data/store.py）
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::adjust::{
    self, adjust_price, pct_vs_ref, reference_prev_close, round_price, FactorSeries, PRICE_FIELDS,
};

static PRICE_MODE_CACHE: OnceLock<Mutex<Option<(Instant, String)>>> = OnceLock::new();

fn mode_cache() -> &'static Mutex<Option<(Instant, String)>> {
    PRICE_MODE_CACHE.get_or_init(|| Mutex::new(None))
}

pub fn clear_price_mode_cache() {
    if let Ok(mut g) = mode_cache().lock() {
        *g = None;
    }
}

pub async fn kline_price_mode(pool: &AnyPool) -> AppResult<String> {
    if let Ok(g) = mode_cache().lock() {
        if let Some((ts, mode)) = g.as_ref() {
            if ts.elapsed() < Duration::from_secs(1) {
                return Ok(mode.clone());
            }
        }
    }
    let mode = if let Some(m) = db::get_meta(pool, "kline_price_mode").await? {
        m
    } else {
        let has = db::exists(pool, "SELECT 1 FROM daily_kline LIMIT 1", &[]).await?;
        if has {
            "legacy_qfq".to_string()
        } else {
            "raw".to_string()
        }
    };
    if let Ok(mut g) = mode_cache().lock() {
        *g = Some((Instant::now(), mode.clone()));
    }
    Ok(mode)
}

pub async fn set_kline_price_mode(pool: &AnyPool, mode: &str) -> AppResult<()> {
    db::set_meta(pool, "kline_price_mode", mode).await?;
    if let Ok(mut g) = mode_cache().lock() {
        *g = Some((Instant::now(), mode.to_string()));
    }
    Ok(())
}

pub async fn list_meta_prefix(
    pool: &AnyPool,
    prefix: &str,
) -> AppResult<std::collections::HashMap<String, String>> {
    let key = db::ident("key");
    let val = db::ident("value");
    let rows = db::fetch_all(
        pool,
        &format!("SELECT {key} AS k, {val} AS v FROM meta WHERE {key} LIKE ?"),
        &[DbVal::text(format!("{prefix}%"))],
    )
    .await?;
    let mut out = std::collections::HashMap::new();
    for r in rows {
        if let (Some(k), Some(v)) = (
            r.get("k").and_then(Value::as_str),
            r.get("v").map(|v| match v {
                Value::Null => String::new(),
                Value::String(s) => s.clone(),
                other => other.to_string(),
            }),
        ) {
            out.insert(k.to_string(), v);
        }
    }
    Ok(out)
}

pub async fn delete_meta_prefix(pool: &AnyPool, prefix: &str) -> AppResult<u64> {
    let key = db::ident("key");
    db::execute(
        pool,
        &format!("DELETE FROM meta WHERE {key} LIKE ?"),
        &[DbVal::text(format!("{prefix}%"))],
    )
    .await
}

pub async fn replace_adj_factors(
    pool: &AnyPool,
    code: &str,
    events: &[(String, f64)],
    source: &str,
) -> AppResult<usize> {
    if crate::codes::is_bj_code(code) {
        return Ok(0);
    }
    let norm = FactorSeries::new(events);
    let now = crate::time::now_cn()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let mut rows: Vec<RowMap> = Vec::new();
    rows.push(RowMap::from_iter([
        ("code".into(), Value::from(code)),
        ("date".into(), Value::from("19000101")),
        ("factor".into(), Value::from(1.0)),
        ("source".into(), Value::from(source)),
        ("updated_at".into(), Value::from(now.clone())),
    ]));
    let mut n = 0usize;
    for (d, f) in norm.events() {
        if d.as_str() <= "19000101" || (f - 1.0).abs() < 1e-9 {
            continue;
        }
        rows.push(RowMap::from_iter([
            ("code".into(), Value::from(code)),
            ("date".into(), Value::from(d)),
            ("factor".into(), Value::from(f)),
            ("source".into(), Value::from(source)),
            ("updated_at".into(), Value::from(now.clone())),
        ]));
        n += 1;
    }
    db::replace_rows(
        pool,
        "DELETE FROM adj_factor WHERE code = ?",
        &[DbVal::text(code)],
        "adj_factor",
        &rows,
        &["code", "date"],
    )
    .await?;
    Ok(n)
}

pub async fn load_factor_series(
    pool: &AnyPool,
    codes: &[String],
) -> AppResult<std::collections::HashMap<String, FactorSeries>> {
    let mut wanted: Vec<String> = Vec::new();
    for c in codes {
        if !c.is_empty() && !crate::codes::is_bj_code(c) && !wanted.contains(c) {
            wanted.push(c.clone());
        }
    }
    let mut out: std::collections::HashMap<String, FactorSeries> = wanted
        .iter()
        .map(|c| (c.clone(), FactorSeries::default()))
        .collect();
    let mut events: std::collections::HashMap<String, Vec<(String, f64)>> =
        std::collections::HashMap::new();
    for batch in wanted.chunks(400) {
        let ph = vec!["?"; batch.len()].join(",");
        let binds: Vec<DbVal> = batch.iter().map(DbVal::text).collect();
        let rows = db::fetch_all(
            pool,
            &format!(
                "SELECT code, date, factor FROM adj_factor WHERE code IN ({ph}) ORDER BY code, date"
            ),
            &binds,
        )
        .await?;
        for r in rows {
            let (Some(c), Some(d)) = (
                r.get("code").and_then(Value::as_str),
                r.get("date").and_then(Value::as_str),
            ) else {
                continue;
            };
            let Some(f) = r.get("factor").and_then(Value::as_f64) else {
                continue;
            };
            events
                .entry(c.to_string())
                .or_default()
                .push((d.to_string(), f));
        }
    }
    for (c, ev) in events {
        out.insert(c, FactorSeries::new(&ev));
    }
    Ok(out)
}

pub async fn adj_factor_on(pool: &AnyPool, code: &str, date: &str) -> AppResult<f64> {
    let mut m = load_factor_series(pool, &[code.to_string()]).await?;
    Ok(m.remove(code).unwrap_or_default().at(date))
}

pub async fn adj_factor_synced_stamp(pool: &AnyPool, code: &str) -> AppResult<String> {
    let rows = db::fetch_all(
        pool,
        "SELECT updated_at FROM adj_factor WHERE code = ? ORDER BY updated_at DESC LIMIT 1",
        &[DbVal::text(code)],
    )
    .await?;
    Ok(rows
        .first()
        .and_then(|r| r.get("updated_at"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string())
}

pub async fn adj_factor_synced_on(pool: &AnyPool, code: &str) -> AppResult<String> {
    let stamp = adj_factor_synced_stamp(pool, code).await?;
    Ok(stamp.chars().take(10).collect())
}

pub async fn save_daily_kline(pool: &AnyPool, rows: &[RowMap]) -> AppResult<usize> {
    let rows = crate::codes::drop_bj_rows(rows.to_vec(), &["code"]);
    if rows.is_empty() {
        return Ok(0);
    }
    let n = db::upsert_many(pool, "daily_kline", &rows, &["code", "date"]).await?;
    crate::modules::data_admin::invalidate_kline_cache();
    Ok(n)
}

pub async fn prev_raw_bar(
    pool: &AnyPool,
    code: &str,
    before_date: &str,
) -> AppResult<Option<RowMap>> {
    let rows = db::fetch_all(
        pool,
        "SELECT date, close FROM daily_kline WHERE code = ? AND date < ? ORDER BY date DESC LIMIT 1",
        &[DbVal::text(code), DbVal::text(before_date)],
    )
    .await?;
    Ok(rows.into_iter().next())
}

pub async fn prev_raw_bars(
    pool: &AnyPool,
    codes: &[String],
    before_date: &str,
) -> AppResult<std::collections::HashMap<String, RowMap>> {
    let uniq: Vec<String> = crate::codes::drop_bj_codes(codes.iter().cloned());
    let mut out = std::collections::HashMap::new();
    if uniq.is_empty() {
        return Ok(out);
    }
    for batch in uniq.chunks(400) {
        let ph = vec!["?"; batch.len()].join(",");
        let mut binds: Vec<DbVal> = batch.iter().map(DbVal::text).collect();
        binds.push(DbVal::text(before_date));
        let sql = format!(
            "SELECT d.code, d.date, d.close FROM daily_kline d JOIN (SELECT code, MAX(date) AS max_date FROM daily_kline WHERE code IN ({ph}) AND date < ? GROUP BY code) x ON d.code = x.code AND d.date = x.max_date"
        );
        for r in db::fetch_all(pool, &sql, &binds).await? {
            if let Some(c) = r.get("code").and_then(Value::as_str) {
                out.insert(c.to_string(), r);
            }
        }
    }
    Ok(out)
}

fn scaled_row(raw: &RowMap, series: &FactorSeries, mode: &str, anchor: f64) -> RowMap {
    let mut out = raw.clone();
    if mode == "none" {
        return out;
    }
    let date = raw.get("date").and_then(Value::as_str).unwrap_or("");
    let f = series.at(date);
    for col in PRICE_FIELDS {
        if let Some(v) = out.get(col).and_then(Value::as_f64) {
            if let Some(nv) = adjust_price(Some(v), f, mode, anchor) {
                out.insert(col.to_string(), Value::from(nv));
            }
        }
    }
    out
}

fn decorate_with_ref(
    out: &mut RowMap,
    raw: &RowMap,
    prev_raw: Option<&RowMap>,
    series: &FactorSeries,
) {
    for col in PRICE_FIELDS {
        let raw_val = raw.get(col).and_then(Value::as_f64);
        let rp = round_price(raw_val);
        out.insert(
            format!("raw_{col}"),
            rp.map(Value::from).unwrap_or(Value::Null),
        );
    }
    let date = raw.get("date").and_then(Value::as_str).unwrap_or("");
    out.insert("factor".into(), Value::from(series.at(date)));
    let mut ref_close = None;
    if let Some(prev) = prev_raw {
        let pc = prev.get("close").and_then(Value::as_f64);
        let pd = prev.get("date").and_then(Value::as_str).unwrap_or("");
        ref_close = reference_prev_close(pc, pd, date, series);
    }
    out.insert(
        "ref_close".into(),
        ref_close.map(Value::from).unwrap_or(Value::Null),
    );
    let pct = pct_vs_ref(raw.get("close").and_then(Value::as_f64), ref_close);
    out.insert("pct".into(), pct.map(Value::from).unwrap_or(Value::Null));
}

/// 对齐 `store.get_kline(code, start, end, adjust, anchor)`。
pub async fn get_kline_adjust(
    pool: &AnyPool,
    code: &str,
    start: &str,
    end: &str,
    adjust_mode: &str,
    anchor: Option<&str>,
) -> AppResult<Vec<RowMap>> {
    let mode = adjust::normalize_adjust(Some(adjust_mode), "none")
        .map_err(crate::error::AppError::bad_request)?;
    let raw_rows = get_kline(pool, code, start, end).await?;
    if mode == "none" || raw_rows.is_empty() {
        return Ok(raw_rows);
    }
    let mut map = load_factor_series(pool, &[code.to_string()]).await?;
    let series = map.remove(code).unwrap_or_default();
    let anchor_factor = match anchor {
        Some(a) if !a.is_empty() => series.at(a),
        _ => series.latest(),
    };
    let mut prev = if let Some(first) = raw_rows.first() {
        let d = first.get("date").and_then(Value::as_str).unwrap_or("");
        prev_raw_bar(pool, code, d).await?
    } else {
        None
    };
    let mut out = Vec::with_capacity(raw_rows.len());
    for raw in &raw_rows {
        let mut row = scaled_row(raw, &series, &mode, anchor_factor);
        decorate_with_ref(&mut row, raw, prev.as_ref(), &series);
        prev = Some(raw.clone());
        out.push(row);
    }
    Ok(out)
}

/// 对齐 `store.get_kline_chart`（默认 qfq、价格四舍五入到分、始终附加装饰字段）。
pub async fn get_kline_chart(
    pool: &AnyPool,
    code: &str,
    start: &str,
    end: &str,
    adjust_mode: &str,
) -> AppResult<Vec<RowMap>> {
    let mode = adjust::normalize_adjust(Some(adjust_mode), "qfq")
        .map_err(crate::error::AppError::bad_request)?;
    let raw_rows = get_kline(pool, code, start, end).await?;
    if raw_rows.is_empty() {
        return Ok(vec![]);
    }
    let mut map = load_factor_series(pool, &[code.to_string()]).await?;
    let series = map.remove(code).unwrap_or_default();
    let anchor = series.latest();
    let first_date = raw_rows[0]
        .get("date")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut prev = prev_raw_bar(pool, code, first_date).await?;
    let mut out = Vec::with_capacity(raw_rows.len());
    for raw in &raw_rows {
        let mut row = scaled_row(raw, &series, &mode, anchor);
        if mode != "none" {
            for col in PRICE_FIELDS {
                if let Some(v) = row.get(col).and_then(Value::as_f64) {
                    if let Some(rv) = round_price(Some(v)) {
                        row.insert(col.to_string(), Value::from(rv));
                    }
                }
            }
        }
        decorate_with_ref(&mut row, raw, prev.as_ref(), &series);
        prev = Some(raw.clone());
        out.push(row);
    }
    Ok(out)
}

pub async fn get_klines_many_adjust(
    pool: &AnyPool,
    codes: &[String],
    start: &str,
    end: &str,
    adjust_mode: &str,
) -> AppResult<std::collections::HashMap<String, std::collections::BTreeMap<String, RowMap>>> {
    let mode = adjust::normalize_adjust(Some(adjust_mode), "none")
        .map_err(crate::error::AppError::bad_request)?;
    let mut out: std::collections::HashMap<String, std::collections::BTreeMap<String, RowMap>> =
        std::collections::HashMap::new();
    let uniq: Vec<String> = crate::codes::drop_bj_codes(codes.iter().cloned());
    for c in &uniq {
        out.entry(c.clone()).or_default();
    }
    if uniq.is_empty() {
        return Ok(out);
    }
    for batch in uniq.chunks(400) {
        let ph = vec!["?"; batch.len()].join(",");
        let mut binds: Vec<DbVal> = batch.iter().map(DbVal::text).collect();
        binds.push(DbVal::text(start));
        binds.push(DbVal::text(end));
        let rows = db::fetch_all(
            pool,
            &format!("SELECT * FROM daily_kline WHERE code IN ({ph}) AND date>=? AND date<=? ORDER BY code, date"),
            &binds,
        ).await?;
        for r in rows {
            if let (Some(c), Some(d)) = (
                r.get("code").and_then(Value::as_str),
                r.get("date").and_then(Value::as_str),
            ) {
                out.entry(c.to_string())
                    .or_default()
                    .insert(d.to_string(), r);
            }
        }
    }
    if mode == "none" {
        return Ok(out);
    }
    let series_map = load_factor_series(pool, &uniq).await?;
    let prev_first = prev_raw_bars(pool, &uniq, start).await?;
    for (code, by_date) in out.iter_mut() {
        let series = series_map.get(code).cloned().unwrap_or_default();
        let anchor = series.latest();
        let mut prev = prev_first.get(code).cloned();
        for raw in by_date.values_mut() {
            let raw_clone = raw.clone();
            let mut adj = scaled_row(&raw_clone, &series, &mode, anchor);
            decorate_with_ref(&mut adj, &raw_clone, prev.as_ref(), &series);
            *raw = adj;
            prev = Some(raw_clone);
        }
    }
    Ok(out)
}

pub async fn get_kline_series_many_adjust(
    pool: &AnyPool,
    codes: &[String],
    start: &str,
    end: &str,
    cols: &[&str],
    adjust_mode: &str,
) -> AppResult<std::collections::HashMap<String, Vec<RowMap>>> {
    let mode = adjust::normalize_adjust(Some(adjust_mode), "qfq")
        .map_err(crate::error::AppError::bad_request)?;
    let want: Vec<&str> = if cols.is_empty() {
        vec![
            "code", "date", "open", "high", "low", "close", "volume", "amount",
        ]
    } else {
        cols.to_vec()
    };
    if !want.contains(&"code") || !want.contains(&"date") {
        return Err(crate::error::AppError::Other(
            "cols 必须包含 code 与 date（用于分组与排序）".into(),
        ));
    }
    let col_sql = want.join(",");
    let mut out: std::collections::HashMap<String, Vec<RowMap>> = std::collections::HashMap::new();
    let uniq: Vec<String> = crate::codes::drop_bj_codes(codes.iter().cloned());
    for c in &uniq {
        out.entry(c.clone()).or_default();
    }
    if uniq.is_empty() {
        return Ok(out);
    }
    for batch in uniq.chunks(400) {
        let ph = vec!["?"; batch.len()].join(",");
        let mut binds: Vec<DbVal> = batch.iter().map(DbVal::text).collect();
        binds.push(DbVal::text(start));
        binds.push(DbVal::text(end));
        let rows = db::fetch_all(
            pool,
            &format!("SELECT {col_sql} FROM daily_kline WHERE code IN ({ph}) AND date>=? AND date<=? ORDER BY code, date"),
            &binds,
        ).await?;
        for r in rows {
            if let Some(c) = r.get("code").and_then(Value::as_str) {
                out.entry(c.to_string()).or_default().push(r);
            }
        }
    }
    let price_cols: Vec<&str> = want
        .iter()
        .copied()
        .filter(|c| PRICE_FIELDS.contains(c))
        .collect();
    if mode == "none" || price_cols.is_empty() {
        return Ok(out);
    }
    let series_map = load_factor_series(pool, &uniq).await?;
    for (code, rows) in out.iter_mut() {
        let series = series_map.get(code).cloned().unwrap_or_default();
        let anchor = series.latest();
        for row in rows.iter_mut() {
            let date = row
                .get("date")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let f = series.at(&date);
            for col in &price_cols {
                if let Some(v) = row.get(*col).and_then(Value::as_f64) {
                    if let Some(adj) = adjust_price(Some(v), f, &mode, anchor) {
                        row.insert(format!("raw_{col}"), Value::from(v));
                        row.insert((*col).to_string(), Value::from(adj));
                    }
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tx_fixture_tests {
    use super::*;

    #[tokio::test]
    async fn fetch_kline_tx_rows_offline_fixture() {
        use axum::{routing::get, Json, Router};
        let app = Router::new().route(
            "/fqkline",
            get(|| async {
                Json(json!({"data": {"sh600000": {"day": [
                    ["2025-01-02", "10.00", "10.50", "10.60", "9.90", "12345"],
                    ["2025-01-03", "10.50", "10.80", "10.90", "10.40", "23456"]
                ]}}}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let rows = fetch_kline_tx_rows_url(
            &http,
            &format!("http://{addr}/fqkline"),
            "sh600000",
            "600000",
            chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            chrono::NaiveDate::from_ymd_opt(2025, 1, 4).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0].get("date").and_then(Value::as_str),
            Some("20250102")
        );
        assert_eq!(rows[0].get("close").and_then(Value::as_f64), Some(10.5));
        assert_eq!(rows[1].get("high").and_then(Value::as_f64), Some(10.9));
        // 旧 fqkline 无 amount，按约定 volume 为手 → ×100 转股
        assert_eq!(
            rows[0].get("volume").and_then(Value::as_f64),
            Some(1_234_500.0)
        );
        assert_eq!(
            rows[1].get("volume").and_then(Value::as_f64),
            Some(2_345_600.0)
        );
        server.abort();
    }

    #[tokio::test]
    async fn fetch_kline_tx_rows_newfqkline_maps_units_and_filters_range() {
        use axum::{routing::get, Json, Router};
        let app = Router::new().route(
            "/newfqkline",
            get(|| async {
                Json(json!({"code": 0, "msg": "", "data": {"sh600519": {"day": [
                    ["2026-12-24", "1500.00", "1510.00", "1520.00", "1490.00", "1000.00", {}, "0.66", "150000.00"],
                    ["2026-12-25", "1510.00", "1532.00", "1542.00", "1520.00", "23102.00", {}, "0.18", "354109.47"],
                    ["2026-12-28", "1530.00", "1535.00", "1540.00", "1525.00", "12000.00", {}, "0.10", "184000.00"]
                ]}}}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let rows = fetch_kline_tx_rows_url(
            &http,
            &format!("http://{addr}/newfqkline"),
            "sh600519",
            "600519",
            chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(),
            chrono::NaiveDate::from_ymd_opt(2026, 12, 25).unwrap(),
        )
        .await
        .unwrap();
        // 区间过滤：2026-12-28 不应返回
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["date"], "20261224");
        assert_eq!(rows[1]["date"], "20261225");
        // turnover 百分比 → 小数；amount 万元 → 元；volume 手 → 股（比例约 100）
        assert!((rows[1]["turnover"].as_f64().unwrap() - 0.0018).abs() < 1e-12);
        assert!((rows[1]["amount"].as_f64().unwrap() - 3_541_094_700.0).abs() < 1e-3);
        assert_eq!(rows[0]["volume"].as_f64(), Some(100_000.0));
        assert_eq!(rows[1]["volume"].as_f64(), Some(2_310_200.0));
        server.abort();
    }
    #[tokio::test]
    async fn fetch_kline_chain_uses_rustdx_fallback_and_preserves_tx_error() {
        use axum::http::StatusCode;
        use axum::{routing::get, Json, Router};
        let app = Router::new()
            .route("/empty", get(|| async { Json(json!({"data": {}})) }))
            .route(
                "/fail",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let start = chrono::NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        let end = chrono::NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let override_rows = vec![crate::tdx::map_kline_row(
            "600000", 20261228, 10.0, 10.5, 10.6, 9.9, 1234.5, 5678901.0,
        )
        .unwrap()];
        // 腾讯空响应 → 注入的 rustdx 行兜底（不访问网络）
        let (rows, source) = fetch_kline_chain(
            &http,
            None,
            None,
            "600000",
            start,
            end,
            Some(&format!("http://{addr}/empty")),
            Some(override_rows),
        )
        .await
        .unwrap();
        assert_eq!(source, "rustdx");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["date"], "20261228");
        assert_eq!(rows[0]["volume"], 123450.0);
        assert_eq!(rows[0]["amount"], 5678901.0);

        // 腾讯 HTTP 失败且无任何备用源 → 保留原 tx 错误；禁用 tdx 不应误触 TCP
        let disabled = crate::tdx::TdxConfig::default().with_enabled(false);
        let err = fetch_kline_chain(
            &http,
            None,
            Some(&disabled),
            "600000",
            start,
            end,
            Some(&format!("http://{addr}/fail")),
            None,
        )
        .await
        .unwrap_err();
        assert!(!err.message().is_empty(), "{}", err.message());

        // 腾讯空响应、无备用源 → 空结果不误报错
        let (rows, source) = fetch_kline_chain(
            &http,
            None,
            Some(&disabled),
            "600000",
            start,
            end,
            Some(&format!("http://{addr}/empty")),
            None,
        )
        .await
        .unwrap();
        assert!(rows.is_empty());
        assert_eq!(source, "tencent");
        server.abort();
    }
}
