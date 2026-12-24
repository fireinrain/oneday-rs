//! 数据健康检查（对齐 `app/health.py`）：按交易日算滞后、按年覆盖、股票池与净收益回填缺口。
use serde_json::{json, Value};

use crate::db;
use crate::state::AppState;
use crate::store;

/// 每个表期望的「最新数据日期」列。
const DATE_TABLES: [&str; 8] = [
    "daily_kline",
    "limit_up_pool",
    "break_pool",
    "limit_down_pool",
    "market_snapshot",
    "market_amount",
    "sector_fund_flow",
    "yesterday_zt_perf",
];

/// 允许滞后的交易日数（停市日天然缺 1 天）。
const MAX_LAG_DAYS: i64 = 3;

fn today() -> String {
    crate::time::today_ymd()
}

/// 最新日期滞后 ref 多少个**交易日**；日历不覆盖时返回 None。
async fn lag_trading_days(
    state: &AppState,
    latest: Option<&str>,
    ref_: Option<&str>,
) -> Option<i64> {
    let latest = latest?;
    let ref_ = ref_.map(str::to_string).unwrap_or_else(today);
    if latest >= ref_.as_str() {
        return Some(0);
    }
    let mut n = store::trading_days_between(&state.db, latest, &ref_)
        .await
        .ok()?
        .len() as i64;
    if store::is_trading_day(&state.db, &ref_).await.ok().flatten() == Some(true) {
        n += 1;
    }
    Some(n)
}

struct YearStat {
    year: String,
    dates: i64,
    codes: i64,
}

async fn year_stats(state: &AppState) -> Vec<YearStat> {
    let mut rows = db::fetch_all(
        &state.db,
        "SELECT year, dates, codes, rows FROM kline_year_stat ORDER BY year",
        &[],
    )
    .await
    .unwrap_or_default();
    if rows.is_empty() {
        // 汇总表尚未生成：按年 GROUP BY 现算（与源 db.kline_stats 的缓存口径一致）
        rows = db::fetch_all(
            &state.db,
            "SELECT substr(date,1,4) AS year, COUNT(DISTINCT date) AS dates, \
             COUNT(DISTINCT code) AS codes, COUNT(*) AS rows FROM daily_kline GROUP BY 1 ORDER BY 1",
            &[],
        )
        .await
        .unwrap_or_default();
    }
    rows.iter()
        .map(|r| YearStat {
            year: r
                .get("year")
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v.to_string())
                })
                .unwrap_or_default(),
            dates: r.get("dates").and_then(Value::as_i64).unwrap_or(0),
            codes: r.get("codes").and_then(Value::as_i64).unwrap_or(0),
        })
        .collect()
}

async fn max_date(state: &AppState, table: &str) -> Option<String> {
    db::fetch_scalar_str(&state.db, &format!("SELECT MAX(date) FROM {table}"), &[])
        .await
        .ok()
        .flatten()
}

/// 净收益列的回填缺口（旧库升级后最容易忽略的静默故障）。
async fn pick_perf_cost_gap(state: &AppState) -> Value {
    let row = db::fetch_one(
        &state.db,
        "SELECT COUNT(*) AS total, \
         SUM(CASE WHEN status='done' AND COALESCE(untradable,0)=0 AND n_oo IS NULL THEN 1 ELSE 0 END) AS bad, \
         SUM(CASE WHEN status='done' THEN 1 ELSE 0 END) AS done, \
         SUM(CASE WHEN untradable IS NULL THEN 1 ELSE 0 END) AS no_flag \
         FROM strategy_pick_perf",
        &[],
    )
    .await
    .unwrap_or_default();
    let n = |k: &str| {
        row.as_ref()
            .and_then(|r| r.get(k))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    json!({
        "cost_backfill_pending": n("bad"),
        "cost_backfill_done": n("done"),
        "cost_backfill_total": n("total"),
        "untradable_flag_missing": n("no_flag"),
    })
}

/// 汇总数据新鲜度与覆盖度。
pub async fn data_health(state: &AppState) -> Value {
    let mut latest: Vec<(&'static str, Option<String>)> = Vec::new();
    for t in DATE_TABLES {
        latest.push((t, max_date(state, t).await));
    }
    let today = today();
    let mut lag: Vec<(&'static str, Option<i64>)> = Vec::new();
    for (t, v) in &latest {
        lag.push((t, lag_trading_days(state, v.as_deref(), None).await));
    }
    let lag_of = |t: &str| lag.iter().find(|(k, _)| *k == t).and_then(|(_, v)| *v);

    // 最后一个「应有数据」的交易日
    let mut ref_ = today.clone();
    if store::is_trading_day(&state.db, &ref_).await.ok().flatten() != Some(true) {
        ref_ = store::prev_trading_day(&state.db, &ref_)
            .await
            .ok()
            .flatten()
            .unwrap_or(ref_);
    }

    let tables: Vec<Value> = latest
        .iter()
        .map(|(t, v)| {
            let l = lag_of(t);
            let stale = (l.is_none() && v.is_some()) || l.unwrap_or(0) > MAX_LAG_DAYS;
            json!({"table": t, "latest": v, "lag_trading_days": l, "stale": stale})
        })
        .collect();
    let stale_tables: Vec<&str> = tables
        .iter()
        .filter(|t| t["stale"].as_bool().unwrap_or(false))
        .filter_map(|t| t["table"].as_str())
        .collect();

    let years = year_stats(state).await;
    let covered: std::collections::HashSet<String> = years.iter().map(|y| y.year.clone()).collect();
    let today_year: i32 = today[..4].parse().unwrap_or(2026);
    let gaps: Vec<String> = (2015..=today_year)
        .filter(|y| !covered.contains(&y.to_string()))
        .map(|y| y.to_string())
        .collect();

    let stock_list = store::get_stock_list(&state.db).await.unwrap_or_default();
    let total = stock_list.len();
    let n688 = stock_list
        .iter()
        .filter(|r| {
            r.get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .starts_with("688")
        })
        .count();
    let non_sh_sz = stock_list
        .iter()
        .filter(|r| {
            !matches!(
                r.get("market").and_then(Value::as_str),
                Some("sh") | Some("sz")
            )
        })
        .count();

    let (dates, codes) = super::kline_counts(state).await.unwrap_or((0, 0));
    let max_k = db::fetch_scalar_str(&state.db, "SELECT MAX(date) FROM daily_kline", &[])
        .await
        .ok()
        .flatten();
    let has_today = store::is_trading_day(&state.db, &today)
        .await
        .ok()
        .flatten()
        .is_some();
    let is_today_trading = store::is_trading_day(&state.db, &today)
        .await
        .ok()
        .flatten()
        == Some(true);
    let pool_latest = store::trading_dates(&state.db)
        .await
        .ok()
        .and_then(|d| d.last().cloned());

    // 源 `pick_perf` 字段 = `{**pending_health(), **pick_perf_cost_gap()}`
    let mut pp = crate::modules::strategy::pick_perf::pending_health(state)
        .await
        .unwrap_or_else(|_| json!({}));
    let gap = pick_perf_cost_gap(state).await;
    if let (Some(dst), Some(src)) = (pp.as_object_mut(), gap.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    json!({
        // Python: datetime.now(_CN).isoformat(timespec="seconds") → 带 +08:00 偏移
        "checked_at": crate::time::now_cn().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        "ref_trading_day": ref_,
        "tables": tables,
        "stale_tables": stale_tables,
        "kline": {
            "dates": dates,
            "codes": codes,
            "latest": max_k,
            "lag_trading_days": lag_of("daily_kline"),
            // 源的 kline_stats("years") 只含 year/dates/codes，不含 rows
            "by_year": years.iter().map(|y| json!({"year": y.year, "dates": y.dates, "codes": y.codes})).collect::<Vec<_>>(),
            "empty_years": gaps,
        },
        "calendar": {
            "has_today": has_today,
            "is_today_trading": is_today_trading,
            "pool_latest": pool_latest,
        },
        "stock_list": {"total": total, "688": n688, "non_sh_sz": non_sh_sz},
        "pick_perf": pp,
    })
}

/// 跑一次健康检查并记日志（日更收尾调用）。
pub async fn log_health(state: &AppState) -> Value {
    let h = data_health(state).await;
    let k = &h["kline"];
    tracing::info!(
        "数据健康: 日线 {}(滞后{}个交易日/{}只) 池={} 股票池={}(科创{})",
        k["latest"],
        k["lag_trading_days"],
        k["codes"],
        h["calendar"]["pool_latest"],
        h["stock_list"]["total"],
        h["stock_list"]["688"],
    );
    if let Some(stale) = h["stale_tables"].as_array().filter(|a| !a.is_empty()) {
        tracing::warn!("数据健康: 以下表已滞后(>{MAX_LAG_DAYS}个交易日): {stale:?}");
    }
    if let Some(gaps) = h["kline"]["empty_years"]
        .as_array()
        .filter(|a| !a.is_empty())
    {
        tracing::warn!("数据健康: 这些年份日线为空: {gaps:?}");
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_list_matches_source() {
        assert_eq!(DATE_TABLES.len(), 8);
        assert!(DATE_TABLES.contains(&"daily_kline"));
        assert!(DATE_TABLES.contains(&"yesterday_zt_perf"));
        assert_eq!(MAX_LAG_DAYS, 3);
    }
}
