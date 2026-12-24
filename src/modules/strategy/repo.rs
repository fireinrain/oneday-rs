//! strategy 模块的数据访问与批量查询辅助（对齐 `app/data/store.py` 的
//! `get_klines_many` / `get_kline_series_many` / `stock_name_map` /
//! `upsert_pick_perf` / `upsert_pick_perf_snapshots` / `save_backtest_run` 等）。
use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Map, Value};
use sqlx::SqlitePool;

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use super::factors::py_json_dumps;

/// 批量取多只票日线：`{code: {date: row}}`（400 一批，规避 SQLite 999 变量上限）。
pub async fn get_klines_many(
    pool: &SqlitePool,
    codes: &[String],
    start: &str,
    end: &str,
) -> AppResult<HashMap<String, BTreeMap<String, RowMap>>> {
    let mut out: HashMap<String, BTreeMap<String, RowMap>> = HashMap::new();
    for c in codes {
        out.entry(c.clone()).or_default();
    }
    if codes.is_empty() {
        return Ok(out);
    }
    for batch in codes.chunks(400) {
        let ph = vec!["?"; batch.len()].join(",");
        let mut binds: Vec<DbVal> = batch.iter().map(DbVal::text).collect();
        binds.push(DbVal::text(start));
        binds.push(DbVal::text(end));
        let rows = db::fetch_all(
            pool,
            &format!(
                "SELECT * FROM daily_kline WHERE code IN ({ph}) AND date>=? AND date<=? ORDER BY code, date"
            ),
            &binds,
        )
        .await?;
        for r in rows {
            let (Some(code), Some(date)) = (
                r.get("code").and_then(Value::as_str),
                r.get("date").and_then(Value::as_str),
            ) else {
                continue;
            };
            out.entry(code.to_string())
                .or_default()
                .insert(date.to_string(), r);
        }
    }
    Ok(out)
}

/// 批量取多只票日线（有序列表）：`{code: [按日期升序的 row, ...]}`。
pub async fn get_kline_series_many(
    pool: &SqlitePool,
    codes: &[String],
    start: &str,
    end: &str,
    cols: &[&str],
) -> AppResult<HashMap<String, Vec<RowMap>>> {
    let want = if cols.is_empty() {
        vec![
            "code", "date", "open", "high", "low", "close", "volume", "amount",
        ]
    } else {
        cols.to_vec()
    };
    let col_sql = want.join(",");
    let mut out: HashMap<String, Vec<RowMap>> = HashMap::new();
    for c in codes {
        out.entry(c.clone()).or_default();
    }
    if codes.is_empty() {
        return Ok(out);
    }
    for batch in codes.chunks(400) {
        let ph = vec!["?"; batch.len()].join(",");
        let mut binds: Vec<DbVal> = batch.iter().map(DbVal::text).collect();
        binds.push(DbVal::text(start));
        binds.push(DbVal::text(end));
        let rows = db::fetch_all(
            pool,
            &format!(
                "SELECT {col_sql} FROM daily_kline WHERE code IN ({ph}) AND date>=? AND date<=? ORDER BY code, date"
            ),
            &binds,
        )
        .await?;
        for r in rows {
            let Some(code) = r.get("code").and_then(Value::as_str) else {
                continue;
            };
            out.entry(code.to_string()).or_default().push(r);
        }
    }
    Ok(out)
}

/// 按代码批量取名称（900 一批，与 `store.stock_name_map` 一致，空名称不入表）。
pub async fn stock_name_map(
    pool: &SqlitePool,
    codes: &[String],
) -> AppResult<HashMap<String, String>> {
    let mut todo: Vec<&str> = codes
        .iter()
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .collect();
    todo.sort_unstable();
    todo.dedup();
    let mut out: HashMap<String, String> = HashMap::new();
    for chunk in todo.chunks(900) {
        let ph = vec!["?"; chunk.len()].join(",");
        let binds: Vec<DbVal> = chunk.iter().map(|c| DbVal::text(*c)).collect();
        for r in db::fetch_all(
            pool,
            &format!("SELECT code, name FROM stock_list WHERE code IN ({ph})"),
            &binds,
        )
        .await?
        {
            if let (Some(c), Some(n)) = (
                r.get("code").and_then(Value::as_str),
                r.get("name").and_then(Value::as_str),
            ) {
                let n = n.trim();
                if !n.is_empty() {
                    out.insert(c.to_string(), n.to_string());
                }
            }
        }
    }
    Ok(out)
}

/// `backtest/engine.py::_covers`：已有日线是否够用（末尾覆盖、信号日齐全、行数达 80%）。
pub fn kline_covers(
    rows: &[RowMap],
    need_dates: &BTreeSet<String>,
    need_cover: &str,
    want: i64,
) -> bool {
    if rows.is_empty() {
        return false;
    }
    let mut have: BTreeSet<String> = BTreeSet::new();
    for r in rows {
        if let Some(d) = r.get("date").and_then(Value::as_str) {
            have.insert(d.to_string());
        }
    }
    let max_have = have.iter().max().cloned().unwrap_or_default();
    if max_have.as_str() < need_cover {
        return false;
    }
    if !need_dates.iter().all(|d| have.contains(d)) {
        return false;
    }
    if want > 0 && (rows.len() as f64) < (want as f64) * 0.8 {
        return false;
    }
    true
}

/// `backtest/engine.py::ensure_signal_klines`：为信号涉及个股补拉日线。
///
/// Rust 侧无 akshare，使用现有 `store::ensure_kline_tx`（腾讯 fqkline，与全仓一致）；
/// 拉取失败只告警不阻断（见模块文档「数据源差异」）。
pub async fn ensure_signal_klines(
    state: &AppState,
    signals: &[RowMap],
    span_days: i64,
    hold_days: i64,
) {
    let mut dates_by_code: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for s in signals {
        let code = match s.get("code").and_then(Value::as_str) {
            Some(c) if !c.is_empty() => c.to_string(),
            _ => continue,
        };
        let date = match s.get("date").and_then(Value::as_str) {
            Some(d) if !d.is_empty() => d.to_string(),
            _ => continue,
        };
        dates_by_code.entry(code).or_default().insert(date);
    }
    if dates_by_code.is_empty() {
        return;
    }

    for (code, dates) in dates_by_code {
        if dates.is_empty() {
            continue;
        }
        let dates_sorted: Vec<String> = dates.into_iter().collect();
        let Some(first) = crate::time::parse_ymd(&dates_sorted[0]) else {
            continue;
        };
        let Some(last) =
            crate::time::parse_ymd(dates_sorted.last().map(|s| s.as_str()).unwrap_or(""))
        else {
            continue;
        };
        let start = first - chrono::Duration::days(span_days);
        let need_cover_d = last + chrono::Duration::days(hold_days + 2);
        let mut end_d = last + chrono::Duration::days(20);
        if crate::time::fmt_ymd(&need_cover_d) > crate::time::fmt_ymd(&end_d) {
            end_d = need_cover_d;
        }
        let start_s = crate::time::fmt_ymd(&start);
        let need_cover = crate::time::fmt_ymd(&need_cover_d);
        let end_s = crate::time::fmt_ymd(&end_d);

        let want = store::trading_days_between(&state.db, &start_s, &need_cover)
            .await
            .map(|v| v.len() as i64 + 1)
            .unwrap_or(1);
        let existing = store::get_kline(&state.db, &code, &start_s, &end_s)
            .await
            .unwrap_or_default();
        let need_set: BTreeSet<String> = dates_sorted.iter().cloned().collect();
        if !existing.is_empty() && kline_covers(&existing, &need_set, &need_cover, want) {
            continue;
        }
        match store::ensure_kline_tx(&state.http, &state.db, &code, start, end_d).await {
            Ok(n) => {
                tracing::info!("kline {code}: 补拉 {n} 行（应有约 {want}）");
            }
            Err(e) => {
                let msg: String = e.message().chars().take(120).collect();
                tracing::warn!("kline fetch fail {code}: {msg}");
            }
        }
    }
}

/// `limit_up_pullback.py::_ensure_code_klines` / `zhaban_dip_buy.py::_ensure_code_klines`：
/// 并发 8 补拉候选股日线（窗口化），失败静默忽略。
pub async fn ensure_code_klines(
    state: &AppState,
    codes: &[String],
    start_date: &str,
    end_date: &str,
) {
    if codes.is_empty() {
        return;
    }
    let mut todo: Vec<String> = Vec::new();
    for c in codes {
        let last = store::get_kline_last_date(&state.db, c)
            .await
            .ok()
            .flatten();
        match last {
            Some(l) if l.as_str() >= end_date => continue,
            _ => todo.push(c.clone()),
        }
    }
    if todo.is_empty() {
        return;
    }
    let Some(start) = crate::time::parse_ymd(start_date) else {
        return;
    };
    let Some(end) = crate::time::parse_ymd(end_date) else {
        return;
    };

    use futures::StreamExt;
    let results: Vec<()> = futures::stream::iter(todo.into_iter().map(|code| {
        let st = state.clone();
        async move {
            if let Err(e) = store::ensure_kline_tx(&st.http, &st.db, &code, start, end).await {
                tracing::debug!(
                    "kline fetch fail {code}: {}",
                    e.message().chars().take(120).collect::<String>()
                );
            }
        }
    }))
    .buffer_unordered(8)
    .collect()
    .await;
    let _ = results;
}

/// `store.upsert_pick_perf`：按 (signal_date, strategy, code) 主键 upsert。
pub async fn upsert_pick_perf(pool: &SqlitePool, rows: &[RowMap]) -> AppResult<usize> {
    if rows.is_empty() {
        return Ok(0);
    }
    let now = crate::time::now_iso_secs();
    let mut payloads: Vec<RowMap> = Vec::with_capacity(rows.len());
    for r in rows {
        let mut payload = r.clone();
        payload.insert("updated_at".into(), Value::from(now.clone()));
        payload
            .entry("created_at".to_string())
            .or_insert_with(|| Value::from(now.clone()));
        payloads.push(payload);
    }
    db::upsert_many(
        pool,
        "strategy_pick_perf",
        &payloads,
        &["signal_date", "strategy", "code"],
    )
    .await
}

/// `store.upsert_pick_perf_snapshots`：按 (signal_date, strategy) 主键 upsert。
pub async fn upsert_pick_perf_snapshots(pool: &SqlitePool, rows: &[RowMap]) -> AppResult<usize> {
    if rows.is_empty() {
        return Ok(0);
    }
    let now = crate::time::now_iso_secs();
    let mut payloads: Vec<RowMap> = Vec::with_capacity(rows.len());
    for r in rows {
        let mut payload = r.clone();
        payload.insert("updated_at".into(), Value::from(now.clone()));
        payload
            .entry("created_at".to_string())
            .or_insert_with(|| Value::from(now.clone()));
        payloads.push(payload);
    }
    db::upsert_many(
        pool,
        "pick_perf_snapshot",
        &payloads,
        &["signal_date", "strategy"],
    )
    .await
}

/// `store.get_pick_perf_snapshots`：某信号日各策略的跑批留痕 `{strategy: row}`。
pub async fn get_pick_perf_snapshots(
    pool: &SqlitePool,
    signal_date: &str,
) -> AppResult<HashMap<String, RowMap>> {
    let rows = db::fetch_all(
        pool,
        "SELECT * FROM pick_perf_snapshot WHERE signal_date=?",
        &[DbVal::text(signal_date)],
    )
    .await?;
    let mut out = HashMap::new();
    for r in rows {
        if let Some(s) = r.get("strategy").and_then(Value::as_str) {
            out.insert(s.to_string(), r);
        }
    }
    Ok(out)
}

/// `store.list_pick_perf` 的简化版（用于 pick_perf 复用存量行）。
pub async fn list_pick_perf_by_date(
    pool: &SqlitePool,
    signal_date: &str,
    limit: i64,
) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        pool,
        "SELECT * FROM strategy_pick_perf WHERE signal_date=? \
         ORDER BY signal_date, strategy, score DESC LIMIT ? OFFSET 0",
        &[DbVal::text(signal_date), DbVal::int(limit.max(0))],
    )
    .await
}

/// `store.pending_pick_perf_dates_before`：cutoff 之前仍 pending 且非 awaiting_date 的 signal_date。
pub async fn pending_pick_perf_dates_before(
    pool: &SqlitePool,
    cutoff: &str,
) -> AppResult<Vec<String>> {
    let rows = db::fetch_all(
        pool,
        "SELECT DISTINCT signal_date FROM strategy_pick_perf \
         WHERE status='pending' AND signal_date < ? \
           AND COALESCE(pending_reason,'') <> 'awaiting_date' \
         ORDER BY signal_date",
        &[DbVal::text(cutoff)],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            r.get("signal_date")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect())
}

/// `store.pending_pick_perf_reason_counts`：pending 按原因分组（外加 done 总量）。
pub async fn pending_pick_perf_reason_counts(pool: &SqlitePool) -> AppResult<Map<String, Value>> {
    let rows = db::fetch_all(
        pool,
        "SELECT status, COALESCE(pending_reason,'') AS reason, COUNT(*) AS n \
         FROM strategy_pick_perf GROUP BY status, reason",
        &[],
    )
    .await?;
    let mut out = Map::new();
    for r in rows {
        let status = r.get("status").and_then(Value::as_str).unwrap_or("");
        let reason = r.get("reason").and_then(Value::as_str).unwrap_or("");
        let n = r.get("n").and_then(Value::as_i64).unwrap_or(0);
        if status == "done" {
            let cur = out.get("done").and_then(Value::as_i64).unwrap_or(0);
            out.insert("done".into(), Value::from(cur + n));
        } else {
            let key = if reason.is_empty() { "unknown" } else { reason };
            out.insert(key.to_string(), Value::from(n));
        }
    }
    Ok(out)
}

/// `store.save_backtest_run`：写入 backtest_runs 并返回自增 id。
pub async fn save_backtest_run(
    pool: &SqlitePool,
    strategy: &str,
    date_from: &str,
    date_to: &str,
    params_json: &str,
    metrics_json: &str,
) -> AppResult<i64> {
    let now = crate::time::now_iso_secs();
    db::insert(
        pool,
        "INSERT INTO backtest_runs (strategy, date_from, date_to, params_json, metrics_json, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
        &[
            DbVal::text(strategy),
            DbVal::text(date_from),
            DbVal::text(date_to),
            DbVal::text(params_json),
            DbVal::text(metrics_json),
            DbVal::text(now),
        ],
    )
    .await
}

/// 保留输入顺序的 JSON object（用于 backtest params_json 与 Python json.dumps 完全一致）。
#[derive(Debug, Clone, Default)]
pub struct OrderedParams {
    pub map: Map<String, Value>,
    pub order: Vec<String>,
}

impl<'de> serde::Deserialize<'de> for OrderedParams {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = OrderedParams;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A>(self, mut access: A) -> Result<OrderedParams, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut map = Map::new();
                let mut order: Vec<String> = Vec::new();
                while let Some((k, v)) = access.next_entry::<String, Value>()? {
                    if !map.contains_key(&k) {
                        order.push(k.clone());
                    }
                    map.insert(k, v);
                }
                Ok(OrderedParams { map, order })
            }
        }
        deserializer.deserialize_map(V)
    }
}

/// Python `json.dumps({"params": params, "buy_rule": ..., "hold_days": ...}, ensure_ascii=False, default=str)`。
pub fn backtest_params_json(
    params: &Map<String, Value>,
    order: &[String],
    buy_rule: &str,
    hold_days: i64,
) -> String {
    let inner_parts: Vec<String> = order
        .iter()
        .filter_map(|k| {
            params
                .get(k)
                .map(|v| format!("{}: {}", super::factors::py_json_str(k), py_json_dumps(v)))
        })
        .collect();
    let params_json = format!("{{{}}}", inner_parts.join(", "));
    format!(
        "{{\"params\": {}, \"buy_rule\": {}, \"hold_days\": {}}}",
        params_json,
        super::factors::py_json_str(buy_rule),
        hold_days
    )
}

/// Python `json.dumps(metrics, ensure_ascii=False, default=str)`，保持 metrics 的键顺序。
pub fn backtest_metrics_json(metrics: &Value) -> String {
    py_json_dumps(metrics)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_with_date(d: &str) -> RowMap {
        let mut m = Map::new();
        m.insert("date".into(), Value::from(d));
        m
    }

    #[test]
    fn kline_covers_three_conditions() {
        let rows = vec![
            row_with_date("20260105"),
            row_with_date("20260106"),
            row_with_date("20260107"),
            row_with_date("20260108"),
            row_with_date("20260109"),
        ];
        let need: BTreeSet<String> = ["20260106".to_string(), "20260107".to_string()]
            .into_iter()
            .collect();
        assert!(kline_covers(&rows, &need, "20260109", 5));
        // 末尾未覆盖
        assert!(!kline_covers(&rows, &need, "20260110", 5));
        // 缺少信号日
        let need2: BTreeSet<String> = ["20260112".to_string()].into_iter().collect();
        assert!(!kline_covers(&rows, &need2, "20260109", 5));
        // 行数不足 80%
        let need3: BTreeSet<String> = ["20260106".to_string()].into_iter().collect();
        assert!(!kline_covers(&rows, &need3, "20260109", 10));
        assert!(!kline_covers(&[], &need3, "20260109", 0));
    }

    #[test]
    fn ordered_params_keeps_input_order() {
        let p: OrderedParams = serde_json::from_str(r#"{"b": 1, "a": 2, "b": 3}"#).unwrap();
        assert_eq!(p.order, vec!["b".to_string(), "a".to_string()]);
        assert_eq!(p.map.get("b").and_then(Value::as_i64), Some(3));
        let j = backtest_params_json(&p.map, &p.order, "confirm", 2);
        assert_eq!(
            j,
            r#"{"params": {"b": 3, "a": 2}, "buy_rule": "confirm", "hold_days": 2}"#
        );
        assert!(serde_json::from_str::<OrderedParams>("null").is_err());
        assert!(serde_json::from_str::<OrderedParams>("[1]").is_err());
    }
}
