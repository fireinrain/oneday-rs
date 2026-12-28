//! 历史 AQS v2 评分与后续可成交收益的验证（`auction.validation`）。
use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use super::aqs::{self, fv, limit_down_locked, limit_up_locked, mfe_mae_pct, validation_summary};
use super::snapshot::assemble_items;
use super::store as astore;

const COST_BUY_PCT: f64 = 0.025 + 0.001 + 0.1;
const COST_SELL_PCT: f64 = 0.025 + 0.05 + 0.001 + 0.1;

fn round_to(x: f64, digits: i32) -> f64 {
    crate::modules::common::py_round(x, digits)
}

/// 成本后净收益率（%）。
fn net_pnl_pct(entry: f64, exit: f64) -> Option<f64> {
    if entry == 0.0 || exit == 0.0 {
        return None;
    }
    let gross = (exit / entry - 1.0) * 100.0;
    Some(round_to(gross - COST_BUY_PCT - COST_SELL_PCT, 3))
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

pub async fn validation(state: &AppState, max_dates: i64) -> AppResult<Value> {
    let all_dates = astore::call_auction_dates(state).await?;
    let raw_n = if max_dates == 0 { 120 } else { max_dates };
    let n = raw_n.clamp(1, 240) as usize;
    let dates: Vec<String> = all_dates[all_dates.len().saturating_sub(n)..].to_vec();
    let method = json!({
        "entry": "T 收盘",
        "exit": "T+1 收盘",
        "cost_roundtrip_pct": round_to(COST_BUY_PCT + COST_SELL_PCT, 3),
        "assumptions": [
            "T 日 9:25 信号产生后不以竞价成交价回填买入，按 T 日收盘价入场",
            "严格 T+1：T+1 日收盘价卖出，成本用 strategy/execution.py 同一套费率",
            "剔除不可交易/一字涨停买不进/一字跌停卖不出/缺日线样本",
        ],
    });
    if dates.is_empty() {
        let mut out = Map::new();
        out.insert("method".into(), method);
        out.insert("dates".into(), json!([]));
        out.insert("used_dates".into(), json!([]));
        out.insert("snapshots_total".into(), json!(0));
        out.insert("excluded".into(), json!({}));
        for (k, v) in validation_summary(&[]) {
            out.insert(k, v);
        }
        return Ok(Value::Object(out));
    }
    let mut seen = HashSet::new();
    let dates: Vec<String> = dates
        .into_iter()
        .filter(|d| seen.insert(d.clone()))
        .collect();
    let mut sorted = dates.clone();
    sorted.sort();

    let mut cur_by_date: HashMap<String, Vec<RowMap>> = HashMap::new();
    for d in &sorted {
        cur_by_date.insert(d.clone(), astore::call_auction_rows(state, d).await?);
    }
    let mut code_set: HashSet<String> = HashSet::new();
    for rows in cur_by_date.values() {
        for r in rows {
            if let Some(c) = r.get("code").and_then(Value::as_str) {
                code_set.insert(c.to_string());
            }
        }
    }
    let mut codes: Vec<String> = code_set.into_iter().collect();
    codes.sort();
    let industry_map = {
        let mut m = HashMap::new();
        if !codes.is_empty() {
            m = astore::get_stock_industry(state, &codes)
                .await
                .unwrap_or_default();
        }
        m
    };

    let kline_dates = astore::get_kline_dates(state, Some(240)).await?;
    let first_date = sorted.first().cloned().unwrap_or_default();
    let last_date = sorted.last().cloned().unwrap_or_default();
    let before: Vec<String> = kline_dates
        .iter()
        .filter(|x| x.as_str() < first_date.as_str())
        .cloned()
        .collect();
    let before: Vec<String> = before[before.len().saturating_sub(30)..].to_vec();
    let in_span: Vec<String> = kline_dates
        .iter()
        .filter(|x| x.as_str() >= first_date.as_str() && x.as_str() <= last_date.as_str())
        .cloned()
        .collect();
    let after: Vec<String> = kline_dates
        .iter()
        .filter(|x| x.as_str() > last_date.as_str())
        .take(3)
        .cloned()
        .collect();
    let mut span_set: HashSet<String> = HashSet::new();
    span_set.extend(before);
    span_set.extend(in_span);
    span_set.extend(after);
    let mut span: Vec<String> = span_set.into_iter().collect();
    span.sort();

    let mut klines_by_code: HashMap<String, Vec<RowMap>> = HashMap::new();
    if !codes.is_empty() && !span.is_empty() {
        let maps = crate::store::get_klines_many_adjust(
            &state.db,
            &codes,
            &span[0],
            span.last().map(String::as_str).unwrap_or(""),
            "qfq",
        )
        .await?;
        for (c, m) in maps {
            if !m.is_empty() {
                klines_by_code.insert(c, m.into_values().collect());
            }
        }
    }
    let mut bar_maps: HashMap<String, HashMap<String, RowMap>> = HashMap::new();
    for (c, rs) in &klines_by_code {
        let m: HashMap<String, RowMap> = rs
            .iter()
            .filter_map(|r| {
                r.get("date")
                    .and_then(Value::as_str)
                    .map(|d| (d.to_string(), r.clone()))
            })
            .collect();
        bar_maps.insert(c.clone(), m);
    }

    let mut counted: Map<String, Value> = Map::from_iter(
        [
            "snapshot_rows",
            "no_score",
            "not_rankable",
            "not_tradable",
            "no_next_trading_day",
            "missing_kline_t",
            "missing_kline_t1",
            "limit_up_locked_t",
            "limit_down_locked_t1",
            "bad_price",
            "used",
        ]
        .iter()
        .map(|k| (k.to_string(), json!(0))),
    );
    let bump = |counted: &mut Map<String, Value>, k: &str, n: i64| {
        let v = counted.get(k).and_then(Value::as_i64).unwrap_or(0);
        counted.insert(k.to_string(), json!(v + n));
    };

    let mut rows: Vec<RowMap> = Vec::new();
    let mut used_dates: HashSet<String> = HashSet::new();
    for d in &sorted {
        let cur = cur_by_date.get(d).cloned().unwrap_or_default();
        bump(&mut counted, "snapshot_rows", cur.len() as i64);
        if cur.is_empty() {
            continue;
        }
        let nxt = store::next_open_days(&state.db, d, 1).await?;
        let Some(t1) = nxt.first().cloned() else {
            bump(&mut counted, "no_next_trading_day", cur.len() as i64);
            continue;
        };

        let hist_days = aqs::history_days(&all_dates, d, 5);
        let hist = astore::call_auction_rows_for_dates(state, &hist_days).await?;
        let (prev_date, prev_map, sum5) = {
            let prev_date = hist_days.first().cloned();
            let mut prev_map: HashMap<String, RowMap> = HashMap::new();
            if let Some(pd) = &prev_date {
                for r in &hist {
                    if r.get("date").and_then(Value::as_str) == Some(pd.as_str()) {
                        if let Some(c) = r.get("code").and_then(Value::as_str) {
                            prev_map.insert(c.to_string(), r.clone());
                        }
                    }
                }
            }
            let mut sum5: HashMap<String, (i64, f64)> = HashMap::new();
            for r in &hist {
                let Some(c) = r.get("code").and_then(Value::as_str) else {
                    continue;
                };
                let e = sum5.entry(c.to_string()).or_insert((0, 0.0));
                if let Some(v) = fv(r, "vol") {
                    e.1 += v;
                    e.0 += 1;
                }
            }
            (prev_date, prev_map, sum5)
        };

        let mut feat_klines: HashMap<String, Vec<RowMap>> = HashMap::new();
        for c in cur
            .iter()
            .filter_map(|r| r.get("code").and_then(Value::as_str))
        {
            if feat_klines.contains_key(c) {
                continue;
            }
            let rs = klines_by_code.get(c).cloned().unwrap_or_default();
            let filtered: Vec<RowMap> = rs
                .into_iter()
                .filter(|r| r.get("date").and_then(Value::as_str).unwrap_or("") < d.as_str())
                .collect();
            let start = filtered.len().saturating_sub(21);
            feat_klines.insert(c.to_string(), filtered[start..].to_vec());
        }

        let items = assemble_items(
            state,
            d,
            &cur,
            prev_date.as_deref(),
            &prev_map,
            &sum5,
            &feat_klines,
            &industry_map,
        )
        .await;
        for it in &items {
            if fv(it, "aqs_score").is_none() {
                bump(&mut counted, "no_score", 1);
                continue;
            }
            if !truthy(it.get("aqs_rankable")) {
                bump(&mut counted, "not_rankable", 1);
                continue;
            }
            if !truthy(it.get("aqs_tradable")) {
                bump(&mut counted, "not_tradable", 1);
                continue;
            }
            let code = it
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let empty = HashMap::new();
            let bm = bar_maps.get(&code).unwrap_or(&empty);
            let bar_t = bm.get(d);
            let bar_t1 = bm.get(&t1);
            let Some(bar_t) = bar_t else {
                bump(&mut counted, "missing_kline_t", 1);
                continue;
            };
            let Some(bar_t1) = bar_t1 else {
                bump(&mut counted, "missing_kline_t1", 1);
                continue;
            };
            let entry = fv(bar_t, "close");
            let exit_px = fv(bar_t1, "close");
            let (Some(entry), Some(exit_px)) = (entry, exit_px) else {
                bump(&mut counted, "bad_price", 1);
                continue;
            };
            if entry <= 0.0 || exit_px <= 0.0 {
                bump(&mut counted, "bad_price", 1);
                continue;
            }
            let raw_bar = |bar: &RowMap| -> RowMap {
                let mut m = RowMap::new();
                for k in ["open", "high", "low", "close"] {
                    let v = fv(bar, &format!("raw_{k}")).or_else(|| fv(bar, k));
                    m.insert(k.to_string(), v.map(Value::from).unwrap_or(Value::Null));
                }
                m
            };
            let raw_t = raw_bar(bar_t);
            let raw_t1 = raw_bar(bar_t1);
            let pre_t = fv(bar_t, "ref_close")
                .filter(|v| *v != 0.0)
                .or_else(|| fv(it, "pre_close"));
            if limit_up_locked(&code, &raw_t, pre_t) {
                bump(&mut counted, "limit_up_locked_t", 1);
                continue;
            }
            let pre_t1 = fv(bar_t1, "ref_close")
                .filter(|v| *v != 0.0)
                .or_else(|| fv(bar_t, "raw_close").filter(|v| *v != 0.0))
                .or(Some(entry));
            if limit_down_locked(&code, &raw_t1, pre_t1) {
                bump(&mut counted, "limit_down_locked_t1", 1);
                continue;
            }
            let Some(ret) = net_pnl_pct(entry, exit_px) else {
                bump(&mut counted, "bad_price", 1);
                continue;
            };
            let (mfe, mae) = mfe_mae_pct(Some(entry), std::slice::from_ref(bar_t1));
            let mut row = RowMap::new();
            row.insert("date".into(), Value::from(d.clone()));
            row.insert("code".into(), Value::from(code));
            row.insert(
                "score".into(),
                Value::from(fv(it, "aqs_score").unwrap_or(0.0)),
            );
            row.insert(
                "decile".into(),
                it.get("aqs_decile").cloned().unwrap_or(Value::Null),
            );
            row.insert(
                "candidate".into(),
                Value::Bool(truthy(it.get("aqs_candidate"))),
            );
            row.insert("ret".into(), Value::from(ret));
            row.insert("mfe".into(), mfe.map(Value::from).unwrap_or(Value::Null));
            row.insert("mae".into(), mae.map(Value::from).unwrap_or(Value::Null));
            rows.push(row);
            bump(&mut counted, "used", 1);
            used_dates.insert(d.clone());
        }
    }

    let mut used: Vec<String> = used_dates.into_iter().collect();
    used.sort();
    let summary = validation_summary(&rows);
    let mut out = Map::new();
    out.insert("method".into(), method);
    out.insert("dates".into(), json!(sorted));
    out.insert("used_dates".into(), json!(used));
    out.insert(
        "snapshots_total".into(),
        counted.get("snapshot_rows").cloned().unwrap_or(json!(0)),
    );
    out.insert("excluded".into(), Value::Object(counted));
    for (k, v) in summary {
        out.insert(k, v);
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_return_subtracts_roundtrip_cost() {
        assert_eq!(net_pnl_pct(10.0, 11.0), Some(9.698));
        assert_eq!(net_pnl_pct(10.0, 10.0), Some(-0.302));
        assert_eq!(net_pnl_pct(0.0, 10.0), None);
    }
}
