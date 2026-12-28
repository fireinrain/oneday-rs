//! 策略选股「次日买卖收益」统计（对齐 `app/pick_perf.py`）。
use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use super::execution::{is_sealed_limit_up_ref, net_pnl_pct};
use super::factors::{classify_cycle, limit_pct, py_round, py_truthy_value, row_f64};
use super::picker::{empty_reason_of, signals_for_date, AVOID_KEY};
use super::registry::STRATEGIES;
use super::repo;

pub const ROLLING_DAYS: i64 = 12;
pub const TOP_N: i64 = 60;
pub const MAX_ROWS: i64 = 1000;
pub const MAX_GAP_DAYS: i64 = 14;
pub const COMBOS: [&str; 4] = ["r_oo", "r_oc", "r_co", "r_cc"];

/// b 相对 a 的涨幅（%）；a 为基准价（买入），b 为卖出价。
pub fn pct_ret(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    let a = a?;
    let b = b?;
    if a <= 0.0 {
        return None;
    }
    Some(py_round((b / a - 1.0) * 100.0, 3))
}

/// 成本后净收益率（%）。
pub fn net_pct(buy: Option<f64>, sell: Option<f64>) -> Option<f64> {
    let buy = buy?;
    let sell = sell?;
    if buy <= 0.0 {
        return None;
    }
    net_pnl_pct(Some(buy), Some(sell))
}

async fn cycle_of(state: &AppState, d: &str) -> String {
    match crate::modules::review::daily_overview(state, d).await {
        Ok(ov) => classify_cycle(
            ov.get("zt_count").and_then(Value::as_i64).unwrap_or(0),
            ov.get("dt_count").and_then(Value::as_i64).unwrap_or(0),
            ov.get("seal_rate").and_then(Value::as_f64).unwrap_or(0.0),
            ov.get("max_height").and_then(Value::as_i64).unwrap_or(0),
            ov.get("amount_chg").and_then(Value::as_f64),
        )
        .to_string(),
        Err(_) => String::new(),
    }
}

/// d 之后的 n 个交易日（升序），以 trade_calendar 为权威，缺失时退回池 + 14 天间隔防护。
pub async fn next_dates(
    state: &AppState,
    dates: &[String],
    d: &str,
    n: i64,
) -> AppResult<Vec<String>> {
    let cal = store::next_open_days(&state.db, d, n).await?;
    if !cal.is_empty() {
        return Ok(cal);
    }
    let Some(i) = dates.iter().position(|x| x == d) else {
        return Ok(vec![]);
    };
    let Some(base) = crate::time::parse_ymd(d) else {
        return Ok(vec![]);
    };
    let mut out: Vec<String> = Vec::new();
    for nd in dates.iter().skip(i + 1) {
        let Some(nd_date) = crate::time::parse_ymd(nd) else {
            continue;
        };
        let gap = (nd_date - base).num_days();
        if gap > MAX_GAP_DAYS {
            break;
        }
        out.push(nd.clone());
        if out.len() as i64 == n {
            break;
        }
    }
    Ok(out)
}

/// 跑批留痕：某策略在某信号日跑了没有、几条信号、为什么空仓。
fn snapshot_row(
    strategy: &str,
    d: &str,
    cycle: &str,
    sigs: &[RowMap],
    prev: Option<&RowMap>,
) -> RowMap {
    let tradeable: Vec<&RowMap> = sigs
        .iter()
        .filter(|s| {
            !s.get("mode")
                .and_then(Value::as_str)
                .unwrap_or("")
                .contains(AVOID_KEY)
        })
        .collect();
    let mut reason = String::new();
    if sigs.is_empty() || tradeable.is_empty() {
        let reuse_ok = prev
            .map(|p| {
                py_truthy_value(p.get("signal_count")) && py_truthy_value(p.get("tradeable_count"))
            })
            .unwrap_or(false);
        if reuse_ok {
            reason = String::new();
        } else {
            reason = empty_reason_of(strategy, cycle, sigs);
        }
    }
    let env_json = prev
        .and_then(|p| p.get("env_json"))
        .cloned()
        .unwrap_or(Value::Null);

    let mut m = Map::new();
    m.insert("signal_date".into(), Value::from(d));
    m.insert("strategy".into(), Value::from(strategy));
    m.insert("cycle".into(), Value::from(cycle));
    m.insert("signal_count".into(), Value::from(sigs.len() as i64));
    m.insert(
        "tradeable_count".into(),
        Value::from(tradeable.len() as i64),
    );
    m.insert("empty_reason".into(), Value::from(reason));
    m.insert("env_json".into(), env_json);
    m
}

/// T+1/T+2 是否处于停牌（无日线）而非「数据没抓到」。
pub fn is_suspended(
    km: Option<&BTreeMap<String, RowMap>>,
    buy_date: &str,
    sell_date: &str,
) -> bool {
    let Some(km) = km else {
        return false;
    };
    if km.is_empty() || buy_date.is_empty() || sell_date.is_empty() {
        return false;
    }
    if km.contains_key(buy_date) || km.contains_key(sell_date) {
        return false;
    }
    let has_before = km.keys().any(|d| d.as_str() < buy_date);
    let has_after = km.keys().any(|d| d.as_str() > sell_date);
    has_before && has_after
}

/// 按信号日/买入日/卖出日拼一行（收益待 K 线回填）。
fn build_row(
    strategy: &str,
    d: &str,
    buy_d: &str,
    sell_d: &str,
    sig: &RowMap,
    cycle: &str,
) -> RowMap {
    let mode = sig
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let name = sig
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut m = Map::new();
    m.insert("signal_date".into(), Value::from(d));
    m.insert("strategy".into(), Value::from(strategy));
    m.insert(
        "code".into(),
        sig.get("code").cloned().unwrap_or(Value::Null),
    );
    m.insert("name".into(), Value::from(name));
    m.insert("mode".into(), Value::from(mode.clone()));
    m.insert(
        "score".into(),
        sig.get("score").cloned().unwrap_or(Value::Null),
    );
    m.insert(
        "tradeable".into(),
        Value::from(if mode.contains(AVOID_KEY) { 0i64 } else { 1i64 }),
    );
    m.insert("cycle".into(), Value::from(cycle));
    m.insert(
        "meta_json".into(),
        sig.get("meta_json").cloned().unwrap_or(Value::Null),
    );
    m.insert("buy_date".into(), Value::from(buy_d));
    m.insert("sell_date".into(), Value::from(sell_d));
    m.insert("status".into(), Value::from("pending"));
    m
}

/// 需要兜底重算的 pending 日期（孤儿日）升序列表。
pub async fn orphan_pending_dates(
    state: &AppState,
    today: &str,
    max_age: i64,
) -> AppResult<Vec<String>> {
    let today = if today.is_empty() {
        crate::time::today_ymd()
    } else {
        today.to_string()
    };
    let cutoff = crate::time::parse_ymd(&today)
        .map(|d| crate::time::fmt_ymd(&(d - chrono::Duration::days(max_age))))
        .unwrap_or(today);
    repo::pending_pick_perf_dates_before(&state.db, &cutoff).await
}

/// 按原因统计 pending 行。
pub async fn pending_health(state: &AppState) -> AppResult<Value> {
    Ok(Value::Object(
        repo::pending_pick_perf_reason_counts(&state.db).await?,
    ))
}

/// 兜底重算孤儿 pending 日：只补日期与收益，不重跑策略。
pub async fn reconcile_orphans(state: &AppState, today: &str, max_age: i64) -> AppResult<Value> {
    let dates = orphan_pending_dates(state, today, max_age).await?;
    let mut out: Vec<Value> = Vec::new();
    for d in &dates {
        match run_date(state, d, None, false).await {
            Ok(v) => out.push(v),
            Err(e) => {
                tracing::error!("reconcile_orphans: {} 重算失败: {}", d, e.message());
                let msg: String = e.message().chars().take(200).collect();
                out.push(serde_json::json!({"date": d, "error": msg}));
            }
        }
    }
    let after = pending_health(state).await?;
    tracing::info!(
        "reconcile_orphans: 扫到 {} 个孤儿日，处理后 pending 构成={}",
        dates.len(),
        after
    );
    Ok(serde_json::json!({
        "ok": true,
        "dates": dates,
        "detail": out,
        "pending": after,
    }))
}

/// 重算单个信号日 d。
pub async fn run_date(
    state: &AppState,
    d: &str,
    strategies: Option<&[String]>,
    force: bool,
) -> AppResult<Value> {
    let dates = store::trading_dates(&state.db).await?;
    if !dates.iter().any(|x| x == d) {
        return Ok(serde_json::json!({"date": d, "skipped": "非交易日或无池数据"}));
    }
    let nxt = next_dates(state, &dates, d, 2).await?;
    let buy_d = nxt.first().cloned().unwrap_or_default();
    let sell_d = nxt.get(1).cloned().unwrap_or_default();

    let prev_snap = repo::get_pick_perf_snapshots(&state.db, d).await?;
    let cached_rows = repo::list_pick_perf_by_date(&state.db, d, MAX_ROWS).await?;
    let mut cached: HashMap<String, Vec<RowMap>> = HashMap::new();
    for r in cached_rows {
        let sg = r
            .get("strategy")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        cached.entry(sg).or_default().push(r);
    }

    let cycle = cycle_of(state, d).await;
    let default_strategies: Vec<String> =
        STRATEGIES.iter().map(|(k, _, _)| k.to_string()).collect();
    let strategy_list: Vec<String> = match strategies {
        Some(list) if !list.is_empty() => list.to_vec(),
        _ => default_strategies,
    };

    let mut rows: Vec<RowMap> = Vec::new();
    let mut reran: Vec<String> = Vec::new();
    let mut snaps: Vec<RowMap> = Vec::new();
    for sg in &strategy_list {
        let hit = cached.get(sg);
        if hit.map(|h| !h.is_empty()).unwrap_or(false) && !force {
            let hit_rows = hit.cloned().unwrap_or_default();
            let snap = snapshot_row(sg, d, &cycle, &hit_rows, prev_snap.get(sg));
            rows.extend(hit_rows);
            snaps.push(snap);
            continue;
        }
        reran.push(sg.clone());
        let sigs = signals_for_date(state, sg, d, &Map::new(), TOP_N).await;
        if sigs.is_empty() {
            tracing::info!("pick_perf: 策略 {sg} @ {d} 无信号（0 样本）");
        }
        for sig in &sigs {
            rows.push(build_row(sg, d, &buy_d, &sell_d, sig, &cycle));
        }
        let snap = snapshot_row(sg, d, &cycle, &sigs, None);
        snaps.push(snap);
    }
    repo::upsert_pick_perf_snapshots(&state.db, &snaps).await?;

    for r in rows.iter_mut() {
        r.insert("buy_date".into(), Value::from(buy_d.clone()));
        r.insert("sell_date".into(), Value::from(sell_d.clone()));
    }

    let settled_idx: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            let b = r.get("buy_date").and_then(Value::as_str).unwrap_or("");
            let s = r.get("sell_date").and_then(Value::as_str).unwrap_or("");
            !b.is_empty() && !s.is_empty()
        })
        .map(|(i, _)| i)
        .collect();

    let mut kmaps: HashMap<String, BTreeMap<String, RowMap>> = HashMap::new();
    if !settled_idx.is_empty() {
        let mut need: BTreeMap<String, RowMap> = BTreeMap::new();
        for &idx in &settled_idx {
            let r = &rows[idx];
            let code = r.get("code").and_then(Value::as_str).unwrap_or("");
            let name = r.get("name").and_then(Value::as_str).unwrap_or("");
            let mut sig = Map::new();
            sig.insert("code".into(), Value::from(code));
            sig.insert("name".into(), Value::from(name));
            sig.insert("date".into(), Value::from(d));
            need.insert(code.to_string(), sig);
        }
        let need_signals: Vec<RowMap> = need.into_values().collect();
        repo::ensure_signal_klines(state, &need_signals, 30, 2).await;

        let (Some(buy_date), Some(sell_date)) = (
            crate::time::parse_ymd(&buy_d),
            crate::time::parse_ymd(&sell_d),
        ) else {
            return Err(crate::error::AppError::Other(format!(
                "time data '{}' does not match format '%Y%m%d'",
                if buy_d.is_empty() { &sell_d } else { &buy_d }
            )));
        };
        let b0 = crate::time::fmt_ymd(&(buy_date - chrono::Duration::days(10)));
        let s1 = crate::time::fmt_ymd(&(sell_date + chrono::Duration::days(10)));
        let codes: Vec<String> = settled_idx
            .iter()
            .filter_map(|&idx| {
                rows[idx]
                    .get("code")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        kmaps = repo::get_klines_many(&state.db, &codes, &b0, &s1, "hfq").await?;

        for &idx in &settled_idx {
            let row = &mut rows[idx];
            let code = row
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let buy_date = row
                .get("buy_date")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let sell_date = row
                .get("sell_date")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let km = kmaps.get(&code).cloned().unwrap_or_default();
            let k1 = km.get(&buy_date);
            let k2 = km.get(&sell_date);
            let o1a = k1.and_then(|k| row_f64(k, "open"));
            let c1a = k1.and_then(|k| row_f64(k, "close"));
            let o2a = k2.and_then(|k| row_f64(k, "open"));
            let c2a = k2.and_then(|k| row_f64(k, "close"));
            let o1 = k1.and_then(|k| row_f64(k, "raw_open")).or(o1a);
            let c1 = k1.and_then(|k| row_f64(k, "raw_close")).or(c1a);
            let o2 = k2.and_then(|k| row_f64(k, "raw_open")).or(o2a);
            let c2 = k2.and_then(|k| row_f64(k, "raw_close")).or(c2a);

            let set_val = |row: &mut RowMap, key: &str, v: Option<f64>| {
                row.insert(key.into(), v.map(Value::from).unwrap_or(Value::Null));
            };
            set_val(row, "open_1", o1);
            set_val(row, "close_1", c1);
            set_val(row, "open_2", o2);
            set_val(row, "close_2", c2);
            set_val(row, "r_oo", pct_ret(o1a, o2a));
            set_val(row, "r_oc", pct_ret(o1a, c2a));
            set_val(row, "r_co", pct_ret(c1a, o2a));
            set_val(row, "r_cc", pct_ret(c1a, c2a));

            let sig_row = km.get(d);
            let sig_close = sig_row.and_then(|k| row_f64(k, "close"));
            let name = row.get("name").and_then(Value::as_str).unwrap_or("");
            let mut raw_k1 = RowMap::new();
            if let Some(k) = k1 {
                for col in ["open", "high", "low", "close"] {
                    raw_k1.insert(
                        col.into(),
                        k.get(&format!("raw_{col}"))
                            .or_else(|| k.get(col))
                            .cloned()
                            .unwrap_or(Value::Null),
                    );
                }
            }
            let ref_close = k1.and_then(|k| row_f64(k, "ref_close"));
            let base_close = ref_close
                .or_else(|| {
                    sig_row.and_then(|k| row_f64(k, "raw_close").or_else(|| row_f64(k, "close")))
                })
                .or(sig_close);
            let sealed = k1
                .map(|_| {
                    is_sealed_limit_up_ref(
                        &raw_k1,
                        base_close,
                        Some(limit_pct(&code, name)),
                        ref_close,
                    )
                })
                .unwrap_or(false);
            row.insert(
                "untradable".into(),
                Value::from(if sealed { 1i64 } else { 0i64 }),
            );
            let n_oo = if sealed { None } else { net_pct(o1a, o2a) };
            let n_oc = if sealed { None } else { net_pct(o1a, c2a) };
            let n_co = if sealed { None } else { net_pct(c1a, o2a) };
            let n_cc = if sealed { None } else { net_pct(c1a, c2a) };
            set_val(row, "n_oo", n_oo);
            set_val(row, "n_oc", n_oc);
            set_val(row, "n_co", n_co);
            set_val(row, "n_cc", n_cc);
            if o1.is_some() && c1.is_some() && o2.is_some() && c2.is_some() {
                row.insert("status".into(), Value::from("done"));
                row.insert("pending_reason".into(), Value::from(""));
            } else {
                row.insert("status".into(), Value::from("pending"));
                row.insert("pending_reason".into(), Value::from("no_kline"));
            }
        }
    }

    let today = crate::time::today_ymd();
    for row in rows.iter_mut() {
        if row.get("status").and_then(Value::as_str) == Some("done") {
            continue;
        }
        let sd = row
            .get("sell_date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let bd = row
            .get("buy_date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let code = row
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if bd.is_empty() || sd.is_empty() {
            row.insert("pending_reason".into(), Value::from("calendar_gap"));
        } else if sd.as_str() > today.as_str() {
            row.insert("pending_reason".into(), Value::from("awaiting_date"));
        } else if is_suspended(kmaps.get(&code), &bd, &sd) {
            row.insert("status".into(), Value::from("skipped"));
            row.insert("pending_reason".into(), Value::from("suspended"));
        } else {
            row.insert("pending_reason".into(), Value::from("no_kline"));
        }
    }

    let filled = rows
        .iter()
        .filter(|r| r.get("status").and_then(Value::as_str) == Some("done"))
        .count() as i64;
    let n = repo::upsert_pick_perf(&state.db, &rows).await?;
    Ok(serde_json::json!({
        "date": d,
        "buy_date": buy_d,
        "sell_date": sell_d,
        "rows": n,
        "filled": filled,
        "reused": reran.is_empty() && !force,
    }))
}

/// 滚动重算最近 days 个交易日（含今日）。
pub async fn run_recent(
    state: &AppState,
    end: &str,
    days: i64,
    strategies: Option<&[String]>,
    force: bool,
    only_dates: Option<&[String]>,
) -> AppResult<Value> {
    let dates = store::trading_dates(&state.db).await?;
    if dates.is_empty() {
        return Ok(serde_json::json!({"ok": false, "error": "无交易日数据"}));
    }
    let window: Vec<String>;
    if let Some(only) = only_dates.filter(|v| !v.is_empty()) {
        let set: HashSet<&str> = only.iter().map(|s| s.as_str()).collect();
        window = dates
            .iter()
            .filter(|d| set.contains(d.as_str()))
            .cloned()
            .collect();
        if window.is_empty() {
            return Ok(serde_json::json!({
                "ok": false,
                "error": format!("指定日期均非交易日: {}", only.join(",")),
            }));
        }
    } else {
        let end_d = if end.is_empty() {
            dates.last().cloned().unwrap_or_default()
        } else {
            end.to_string()
        };
        let i = dates
            .iter()
            .position(|x| x == &end_d)
            .unwrap_or(dates.len() - 1);
        let start = (i as i64 - days + 1).max(0) as usize;
        window = if start > i {
            Vec::new()
        } else {
            dates[start..=i].to_vec()
        };
    }
    let mut out: Vec<Value> = Vec::new();
    for d in &window {
        out.push(run_date(state, d, strategies, force).await?);
    }
    let sum_rows: i64 = out
        .iter()
        .map(|x| x.get("rows").and_then(Value::as_i64).unwrap_or(0))
        .sum();
    let sum_filled: i64 = out
        .iter()
        .map(|x| x.get("filled").and_then(Value::as_i64).unwrap_or(0))
        .sum();
    let signals_ran: i64 = out
        .iter()
        .map(|x| {
            if x.get("reused").and_then(Value::as_bool).unwrap_or(false) {
                0
            } else {
                1
            }
        })
        .sum();
    Ok(serde_json::json!({
        "ok": true,
        "from": window.first().cloned().unwrap_or_default(),
        "to": window.last().cloned().unwrap_or_default(),
        "days": window.len() as i64,
        "rows": sum_rows,
        "filled": sum_filled,
        "signals_ran": signals_ran,
        "detail": out,
    }))
}

/// 供 scheduler 日更调用：滚动重算（end=today）+ 写 `fetch:pick_perf:{today}` + 孤儿 pending 兜底。
pub async fn pick_perf_daily(state: &AppState, today: &str) -> AppResult<Value> {
    let run = run_recent(state, today, ROLLING_DAYS, None, false, None).await?;
    crate::db::set_fetch_meta(&state.db, today, "pick_perf").await?;
    let reconcile = reconcile_orphans(state, "", 5).await?;
    Ok(serde_json::json!({"run": run, "reconcile": reconcile}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pct_ret_and_net_pct() {
        assert_eq!(pct_ret(Some(10.0), Some(11.0)), Some(10.0));
        assert_eq!(pct_ret(Some(0.0), Some(11.0)), None);
        assert_eq!(pct_ret(Some(10.0), None), None);
        assert_eq!(pct_ret(None, Some(11.0)), None);
        assert_eq!(net_pct(Some(0.0), Some(11.0)), None);
        assert_eq!(net_pct(Some(10.0), None), None);
        let v = net_pct(Some(10.0), Some(11.0)).unwrap();
        assert!((v - 9.698).abs() < 1e-9);
    }

    #[test]
    fn suspended_detection() {
        let mut km: BTreeMap<String, RowMap> = BTreeMap::new();
        km.insert("20260908".into(), Map::new());
        km.insert("20260915".into(), Map::new());
        assert!(is_suspended(Some(&km), "20260909", "20260910"));
        // 买入日有数据 → 不是停牌
        assert!(!is_suspended(Some(&km), "20260908", "20260910"));
        // 缺少之前或之后 → 不是停牌
        let mut km2: BTreeMap<String, RowMap> = BTreeMap::new();
        km2.insert("20260915".into(), Map::new());
        assert!(!is_suspended(Some(&km2), "20260909", "20260910"));
        let mut km3: BTreeMap<String, RowMap> = BTreeMap::new();
        km3.insert("20260908".into(), Map::new());
        assert!(!is_suspended(Some(&km3), "20260909", "20260910"));
        assert!(!is_suspended(None, "20260909", "20260910"));
        assert!(!is_suspended(Some(&km), "", "20260910"));
    }

    #[test]
    fn snapshot_row_rules() {
        let sigs: Vec<RowMap> = vec![serde_json::from_value(json!({
            "code": "600000", "mode": "弱转强", "name": "测试"
        }))
        .unwrap()];
        let avoid: Vec<RowMap> = vec![serde_json::from_value(json!({
            "code": "600000", "mode": "诱多出货(回避)"
        }))
        .unwrap()];
        let r = snapshot_row("stock-skill", "20260105", "震荡", &sigs, None);
        assert_eq!(r.get("signal_count").and_then(Value::as_i64), Some(1));
        assert_eq!(r.get("tradeable_count").and_then(Value::as_i64), Some(1));
        assert_eq!(r.get("empty_reason").and_then(Value::as_str), Some(""));
        let r2 = snapshot_row("stock-skill", "20260105", "震荡", &avoid, None);
        assert_eq!(r2.get("tradeable_count").and_then(Value::as_i64), Some(0));
        assert!(r2
            .get("empty_reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains("回避"));
        let prev: RowMap = serde_json::from_value(json!({
            "signal_count": 2, "tradeable_count": 2, "env_json": "{}"
        }))
        .unwrap();
        let r3 = snapshot_row("stock-skill", "20260105", "震荡", &[], Some(&prev));
        assert_eq!(r3.get("empty_reason").and_then(Value::as_str), Some(""));
        assert_eq!(r3.get("env_json").and_then(Value::as_str), Some("{}"));

        let prev0: RowMap = serde_json::from_value(json!({
            "signal_count": 0, "tradeable_count": 0, "env_json": null
        }))
        .unwrap();
        let r4 = snapshot_row("stock-skill", "20260105", "震荡", &[], Some(&prev0));
        assert_eq!(
            r4.get("empty_reason").and_then(Value::as_str),
            Some("该交易日无符合所选策略的标的。")
        );
        assert!(r4.get("env_json").map(Value::is_null).unwrap_or(false));
    }

    #[test]
    fn build_row_fields() {
        let sig: RowMap = serde_json::from_value(json!({
            "code": "600000", "name": null, "mode": "弱转强", "score": 88.5, "meta_json": "{}"
        }))
        .unwrap();
        let r = build_row(
            "stock-skill",
            "20260105",
            "20260106",
            "20260107",
            &sig,
            "主升",
        );
        assert_eq!(r.get("name").and_then(Value::as_str), Some(""));
        assert_eq!(r.get("tradeable").and_then(Value::as_i64), Some(1));
        assert_eq!(r.get("status").and_then(Value::as_str), Some("pending"));
        let sig2: RowMap = serde_json::from_value(json!({
            "code": "600000", "mode": "空·退潮(回避)"
        }))
        .unwrap();
        let r2 = build_row("stock-skill", "20260105", "", "", &sig2, "退潮");
        assert_eq!(r2.get("tradeable").and_then(Value::as_i64), Some(0));
    }
}
