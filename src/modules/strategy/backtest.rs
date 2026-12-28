//! 事件驱动回测引擎（对齐 `app/backtest/engine.py`）。
use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::store;

use super::execution::{is_sealed_limit_up_ref, net_pnl_pct, sell_fill_price};
use super::factors::{
    limit_pct, param_f64, param_i64, param_opt_f64, py_float_str, py_json_dumps,
    py_json_dumps_pairs, py_round, py_sum_f64, py_to_f64, row_f64, row_text,
};
use super::registry::run_strategy;
use super::repo;

pub struct MetricsOut {
    pub value: Value,
    pub json: String,
}

fn num_str(v: f64) -> String {
    py_json_dumps(&Value::from(v))
}

fn int_str(v: i64) -> String {
    v.to_string()
}

fn parse_ymd_err(s: &str) -> AppResult<chrono::NaiveDate> {
    crate::time::parse_ymd(s)
        .ok_or_else(|| AppError::Other(format!("time data '{}' does not match format '%Y%m%d'", s)))
}

/// 回测只需信号日及之后 hold_days+1 根 bar，返回日历宽窗口。
fn kline_window(date_from: &str, date_to: &str, hold_days: i64) -> AppResult<(String, String)> {
    let lo = parse_ymd_err(date_from)? - chrono::Duration::days(30);
    let hi = parse_ymd_err(date_to)? + chrono::Duration::days(30 + (hold_days + 1) * 15);
    Ok((crate::time::fmt_ymd(&lo), crate::time::fmt_ymd(&hi)))
}

/// 去掉「诱多出货/回避」类不可买信号。
fn confirm_good(signals: Vec<RowMap>) -> Vec<RowMap> {
    signals
        .into_iter()
        .filter(|s| {
            !s.get("mode")
                .and_then(Value::as_str)
                .unwrap_or("")
                .contains("回避")
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub async fn run(
    state: &AppState,
    strategy: &str,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
    buy_rule: &str,
    hold_days: i64,
) -> AppResult<MetricsRun> {
    let kline_span = param_i64(params, "kline_span", 45).map_err(AppError::Other)?;
    let signals = run_strategy(state, strategy, date_from, date_to, params).await?;
    let tradable = confirm_good(signals);
    repo::ensure_signal_klines(state, &tradable, kline_span, hold_days).await;

    let high_open = param_f64(params, "high_open_pct", 2.0).map_err(AppError::Other)?;
    let low_open_floor = param_f64(params, "low_open_floor", -1.0).map_err(AppError::Other)?;
    let stop_loss: Option<f64> = match params.get("stop_loss_pct") {
        None => Some(-5.0),
        Some(Value::Null) => None,
        Some(v) => Some(py_to_f64(v).map_err(AppError::Other)?),
    };
    let buy_on: String = match params.get("buy_on") {
        None => "open".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => String::new(),
    };
    let dip_low_floor = param_opt_f64(params, "dip_low_floor", -7.0).map_err(AppError::Other)?;
    let dip_high_ceil = param_opt_f64(params, "dip_high_ceil", 3.0).map_err(AppError::Other)?;

    let mut trades: Vec<Value> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();

    let codes: Vec<String> = tradable
        .iter()
        .filter_map(|s| s.get("code").and_then(Value::as_str).map(str::to_string))
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    let (lo, hi) = kline_window(date_from, date_to, hold_days)?;
    let mut by_code: HashMap<String, BTreeMap<String, RowMap>> =
        repo::get_klines_many(&state.db, &codes, &lo, &hi, "hfq").await?;
    let mut seq_by_code: HashMap<String, Vec<String>> = HashMap::new();
    let mut pos_by_code: HashMap<String, HashMap<String, usize>> = HashMap::new();

    for s in &tradable {
        let d = s
            .get("date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let code = s
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mode = row_text(s, "mode");

        // _index：先查窗口缓存，缺则补拉全历史
        if !pos_by_code.contains_key(&code) {
            let mut m = by_code.get(&code).cloned().unwrap_or_default();
            if !m.contains_key(&d) {
                let rows =
                    store::get_kline_adjust(&state.db, &code, "19000101", "21000101", "hfq", None)
                        .await?;
                m = BTreeMap::new();
                for r in rows {
                    if let Some(dt) = r.get("date").and_then(Value::as_str) {
                        m.insert(dt.to_string(), r);
                    }
                }
                by_code.insert(code.clone(), m);
            }
            let seq: Vec<String> = by_code
                .get(&code)
                .map(|mm| mm.keys().cloned().collect())
                .unwrap_or_default();
            let pos: HashMap<String, usize> = seq
                .iter()
                .enumerate()
                .map(|(i, dt)| (dt.clone(), i))
                .collect();
            seq_by_code.insert(code.clone(), seq);
            pos_by_code.insert(code.clone(), pos);
        }
        let seq = seq_by_code.get(&code).cloned().unwrap_or_default();
        let pos = pos_by_code.get(&code).cloned().unwrap_or_default();
        let Some(&i) = pos.get(&d) else {
            let mut sk = s.clone();
            sk.insert("reason".into(), Value::from("T 日无个股日线"));
            skipped.push(Value::Object(sk));
            continue;
        };
        let nxt: Option<String> = seq.get(i + 1).cloned();
        let t2_idx = i as i64 + 1 + hold_days;
        let t2: Option<String> = if seq.is_empty() {
            None
        } else {
            let idx = if t2_idx < 0 {
                seq.len() as i64 + t2_idx
            } else {
                t2_idx
            };
            if idx >= 0 && (idx as usize) < seq.len() {
                Some(seq[idx as usize].clone())
            } else {
                None
            }
        };
        let Some(nxt) = nxt else {
            let mut sk = s.clone();
            sk.insert("reason".into(), Value::from("无次日交易日"));
            skipped.push(Value::Object(sk));
            continue;
        };
        let Some(k1) = by_code.get(&code).and_then(|m| m.get(&nxt)).cloned() else {
            let mut sk = s.clone();
            sk.insert("reason".into(), Value::from("T+1 无日线"));
            skipped.push(Value::Object(sk));
            continue;
        };
        let open_px = row_f64(&k1, "open").unwrap_or(0.0);
        // 只能用与 k1 同口径（后复权）的 T 日收盘；缺失时 gap=None，不回退原始信号价。
        let prev_close: Option<f64> = by_code
            .get(&code)
            .and_then(|m| m.get(&d))
            .and_then(|r| row_f64(r, "close"))
            .filter(|v| *v != 0.0);

        let gap: Option<f64> = match prev_close {
            Some(pc) if pc != 0.0 => Some(py_round((open_px / pc - 1.0) * 100.0, 2)),
            _ => None,
        };

        let is_weak = mode.contains("弱转强");
        let is_dip = mode.contains("低吸");
        if buy_rule == "confirm" {
            if is_weak {
                if gap.is_none() || gap.unwrap_or(0.0) < high_open {
                    let mut sk = s.clone();
                    sk.insert(
                        "reason".into(),
                        Value::from(format!(
                            "竞价未达高开阈值({}%<{}%)",
                            super::factors::py_opt_float_str(gap),
                            py_float_str(high_open)
                        )),
                    );
                    skipped.push(Value::Object(sk));
                    continue;
                }
            } else if is_dip {
                let bad = gap.is_none()
                    || dip_low_floor
                        .map(|f| gap.unwrap_or(0.0) < f)
                        .unwrap_or(false)
                    || dip_high_ceil
                        .map(|f| gap.unwrap_or(0.0) > f)
                        .unwrap_or(false);
                if bad {
                    let mut sk = s.clone();
                    sk.insert(
                        "reason".into(),
                        Value::from(format!(
                            "低吸窗口未满足({}%)",
                            super::factors::py_opt_float_str(gap)
                        )),
                    );
                    skipped.push(Value::Object(sk));
                    continue;
                }
            } else if gap.map(|g| g < low_open_floor).unwrap_or(false) {
                let mut sk = s.clone();
                sk.insert(
                    "reason".into(),
                    Value::from(format!(
                        "低开超限({}%)",
                        super::factors::py_opt_float_str(gap)
                    )),
                );
                skipped.push(Value::Object(sk));
                continue;
            }
        }

        let entry = if buy_on == "open" {
            open_px
        } else {
            row_f64(&k1, "close")
                .filter(|v| *v != 0.0)
                .unwrap_or(open_px)
        };

        let sealed_base: Option<f64> = by_code
            .get(&code)
            .and_then(|m| m.get(&d))
            .and_then(|r| row_f64(r, "raw_close"))
            .filter(|v| *v != 0.0)
            .or_else(|| s.get("price").and_then(Value::as_f64).filter(|v| *v != 0.0));
        let name = s.get("name").and_then(Value::as_str).unwrap_or("");
        let limit = limit_pct(&code, name);
        let mut raw_k1 = RowMap::new();
        for k in ["open", "high", "low", "close"] {
            raw_k1.insert(
                k.into(),
                k1.get(&format!("raw_{k}"))
                    .or_else(|| k1.get(k))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        }
        let ref_close = row_f64(&k1, "ref_close");
        if buy_on == "open" && is_sealed_limit_up_ref(&raw_k1, sealed_base, Some(limit), ref_close)
        {
            let mut sk = s.clone();
            sk.insert("reason".into(), Value::from("T+1 封死涨停，无法买入"));
            skipped.push(Value::Object(sk));
            continue;
        }

        let k2: Option<RowMap> = t2
            .as_ref()
            .and_then(|dt| by_code.get(&code).and_then(|m| m.get(dt)))
            .cloned();
        let entry_raw = if buy_on == "open" {
            row_f64(&k1, "raw_open")
                .filter(|v| *v != 0.0)
                .unwrap_or(entry)
        } else {
            row_f64(&k1, "raw_close")
                .filter(|v| *v != 0.0)
                .unwrap_or(entry)
        };
        let same_day_raw = |hfq_px: f64| -> f64 {
            if entry == 0.0 || entry_raw == 0.0 {
                hfq_px
            } else {
                crate::modules::common::py_round(entry_raw * hfq_px / entry, 3)
            }
        };
        let mut exit_reason = "次日卖出".to_string();
        let exit_px: Option<f64>;
        let exit_raw: Option<f64>;
        let low = row_f64(&k1, "low");
        if buy_on == "open"
            && stop_loss.is_some()
            && low.is_some()
            && entry != 0.0
            && low.unwrap_or(f64::INFINITY) <= entry * (1.0 + stop_loss.unwrap_or(0.0) / 100.0)
        {
            let stop_pct = stop_loss.unwrap_or(0.0);
            let stop_px = entry * (1.0 + stop_pct / 100.0);
            let (px, why) = sell_fill_price(&k1, entry, stop_px, stop_loss);
            exit_px = Some(px);
            // 止损发生在 k1，与 entry 同日，复权/原始价比例一致。
            exit_raw = Some(same_day_raw(px));
            exit_reason = format!("盘中止损({}%)", py_float_str(stop_pct));
            if why.contains("跳空") || why.contains("一字") {
                exit_reason = format!("盘中止损({}%)·{}", py_float_str(stop_pct), why);
            }
        } else if k2
            .as_ref()
            .and_then(|k| row_f64(k, "open"))
            .map(|o| o != 0.0)
            .unwrap_or(false)
        {
            let px = k2.as_ref().and_then(|k| row_f64(k, "open"));
            exit_px = px;
            let px = px.unwrap_or(entry);
            // 卖出在 k2 日：优先 k2 原始开盘价；缺失时按因子折算
            // raw = entry_raw * (exit/entry) * F(entry)/F(exit)。
            exit_raw = match k2.as_ref().and_then(|k| row_f64(k, "raw_open")) {
                Some(r) => Some(r),
                None => {
                    if entry != 0.0 {
                        let f_entry = row_f64(&k1, "factor").filter(|v| *v != 0.0).unwrap_or(1.0);
                        let f_exit = k2
                            .as_ref()
                            .and_then(|k| row_f64(k, "factor"))
                            .filter(|v| *v != 0.0)
                            .unwrap_or(1.0);
                        Some(crate::modules::common::py_round(
                            entry_raw * px / entry * f_entry / f_exit,
                            3,
                        ))
                    } else {
                        None
                    }
                }
            };
        } else if let Some(c) = row_f64(&k1, "close").filter(|v| *v != 0.0) {
            exit_px = Some(c);
            exit_raw = Some(same_day_raw(c));
        } else {
            exit_px = Some(entry);
            exit_raw = Some(entry_raw);
        }
        let exit_px = exit_px.unwrap_or(entry);

        let pnl = if entry != 0.0 {
            py_round((exit_px / entry - 1.0) * 100.0, 2)
        } else {
            0.0
        };
        let pnl_net = net_pnl_pct(Some(entry), Some(exit_px));
        let day1_high = match (row_f64(&k1, "high"), entry != 0.0) {
            (Some(h), true) if h != 0.0 => py_round((h / entry - 1.0) * 100.0, 2),
            _ => 0.0,
        };
        let day1_low = match (row_f64(&k1, "low"), entry != 0.0) {
            (Some(l), true) if l != 0.0 => py_round((l / entry - 1.0) * 100.0, 2),
            _ => 0.0,
        };

        let mut tr = Map::new();
        tr.insert("date".into(), Value::from(d));
        tr.insert("t1".into(), Value::from(nxt));
        tr.insert("t2".into(), t2.map(Value::from).unwrap_or(Value::Null));
        tr.insert("code".into(), Value::from(code));
        tr.insert("name".into(), s.get("name").cloned().unwrap_or(Value::Null));
        tr.insert("mode".into(), Value::from(mode));
        tr.insert(
            "score".into(),
            s.get("score").cloned().unwrap_or(Value::Null),
        );
        tr.insert("gap".into(), gap.map(Value::from).unwrap_or(Value::Null));
        tr.insert("entry".into(), Value::from(entry));
        tr.insert("exit".into(), Value::from(exit_px));
        tr.insert("entry_raw".into(), Value::from(entry_raw));
        tr.insert(
            "exit_raw".into(),
            exit_raw.map(Value::from).unwrap_or(Value::Null),
        );
        tr.insert("exit_reason".into(), Value::from(exit_reason));
        tr.insert("pnl".into(), Value::from(pnl));
        tr.insert(
            "pnl_net".into(),
            pnl_net.map(Value::from).unwrap_or(Value::Null),
        );
        tr.insert("d1_high_pct".into(), Value::from(day1_high));
        tr.insert("d1_low_pct".into(), Value::from(day1_low));
        tr.insert("strategy".into(), Value::from(strategy));
        trades.push(Value::Object(tr));
    }

    let metrics = compute_metrics(&trades);

    let mut out_params = Map::new();
    out_params.insert("high_open_pct".into(), Value::from(high_open));
    out_params.insert("low_open_floor".into(), Value::from(low_open_floor));
    out_params.insert(
        "dip_low_floor".into(),
        dip_low_floor.map(Value::from).unwrap_or(Value::Null),
    );
    out_params.insert(
        "dip_high_ceil".into(),
        dip_high_ceil.map(Value::from).unwrap_or(Value::Null),
    );
    out_params.insert("hold_days".into(), Value::from(hold_days));
    for (k, v) in params {
        out_params.insert(k.clone(), v.clone());
    }

    let mut out = Map::new();
    out.insert("strategy".into(), Value::from(strategy));
    out.insert("date_from".into(), Value::from(date_from));
    out.insert("date_to".into(), Value::from(date_to));
    out.insert("params".into(), Value::Object(out_params));
    out.insert("metrics".into(), metrics.value.clone());
    out.insert("trades".into(), Value::Array(trades.clone()));
    out.insert("skipped".into(), Value::Array(skipped));
    out.insert("signal_count".into(), Value::from(tradable.len() as i64));
    out.insert("trade_count".into(), Value::from(trades.len() as i64));

    Ok(MetricsRun {
        value: Value::Object(out),
        metrics_value: metrics.value,
        metrics_json: metrics.json,
    })
}

pub struct MetricsRun {
    pub value: Value,
    pub metrics_value: Value,
    pub metrics_json: String,
}

fn trade_f64(t: &Value, key: &str) -> Option<f64> {
    t.get(key).and_then(Value::as_f64)
}

fn trade_day(t: &Value) -> String {
    t.get("t1")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| t.get("date").and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

pub fn compute_metrics(trades: &[Value]) -> MetricsOut {
    let n = trades.len();
    if n == 0 {
        let pairs: Vec<(&str, String)> = vec![
            ("n", int_str(0)),
            ("win_n", int_str(0)),
            ("loss_n", int_str(0)),
            ("win_rate", num_str(0.0)),
            ("avg_pnl", num_str(0.0)),
            ("total_pnl", num_str(0.0)),
            ("profit_factor", num_str(0.0)),
            ("max_drawdown", num_str(0.0)),
            ("final_equity", num_str(100.0)),
            ("avg_win", num_str(0.0)),
            ("avg_loss", num_str(0.0)),
            ("best", num_str(0.0)),
            ("worst", num_str(0.0)),
            (
                "cum_curve",
                py_json_dumps(&serde_json::json!([{"x": "0", "y": 100.0}])),
            ),
        ];
        let json = format!(
            "{{{}}}",
            pairs
                .iter()
                .map(|(k, v)| format!("\"{k}\": {v}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let value = serde_json::json!({
            "n": 0, "win_n": 0, "loss_n": 0, "win_rate": 0.0,
            "avg_pnl": 0.0, "total_pnl": 0.0, "profit_factor": 0.0,
            "max_drawdown": 0.0, "final_equity": 100.0,
            "avg_win": 0.0, "avg_loss": 0.0, "best": 0.0, "worst": 0.0,
            "cum_curve": [{"x": "0", "y": 100.0}],
        });
        return MetricsOut { value, json };
    }

    let pnls: Vec<f64> = trades
        .iter()
        .map(|t| trade_f64(t, "pnl").unwrap_or(0.0))
        .collect();
    let wins: Vec<f64> = pnls.iter().copied().filter(|x| *x > 0.0).collect();
    let losses: Vec<f64> = pnls.iter().copied().filter(|x| *x < 0.0).collect();
    let avg_win = if !wins.is_empty() {
        py_round(py_sum_f64(wins.iter().copied()) / wins.len() as f64, 2)
    } else {
        0.0
    };
    let avg_loss = if !losses.is_empty() {
        py_round(py_sum_f64(losses.iter().copied()) / losses.len() as f64, 2)
    } else {
        0.0
    };
    let total = py_round(py_sum_f64(pnls.iter().copied()), 2);

    // 逐日等权收益曲线
    let mut sorted_trades: Vec<&Value> = trades.iter().collect();
    sorted_trades.sort_by_key(|a| trade_day(a));
    let mut by_day: Vec<(String, Vec<f64>)> = Vec::new();
    let mut day_index: HashMap<String, usize> = HashMap::new();
    for t in sorted_trades {
        let day = trade_day(t);
        let pnl = trade_f64(t, "pnl").unwrap_or(0.0);
        if let Some(&idx) = day_index.get(&day) {
            by_day[idx].1.push(pnl);
        } else {
            day_index.insert(day.clone(), by_day.len());
            by_day.push((day, vec![pnl]));
        }
    }

    let mut series: Vec<Value> = Vec::new();
    let mut equity = 100.0_f64;
    let mut peak = equity;
    let mut mdd = 0.0_f64;
    for (day, day_pnls) in &by_day {
        let day_pnl = py_sum_f64(day_pnls.iter().copied()) / day_pnls.len() as f64;
        equity = py_round(equity * (1.0 + day_pnl / 100.0), 4);
        if equity > peak {
            peak = equity;
        }
        let dd = py_round((peak - equity) / peak * 100.0, 2);
        if dd > mdd {
            mdd = dd;
        }
        series.push(serde_json::json!({"x": day, "y": py_round(equity, 2)}));
    }

    let profit_factor = if !losses.is_empty() {
        let sum_losses = py_sum_f64(losses.iter().copied());
        if sum_losses != 0.0 {
            py_round(py_sum_f64(wins.iter().copied()) / sum_losses.abs(), 2)
        } else {
            999.0
        }
    } else {
        999.0
    };

    let win_rate = py_round(wins.len() as f64 / n as f64 * 100.0, 1);
    // 与源完全一致：源在 `for day, pnls in by_day.items()` 中覆盖了外层 `pnls`，
    // 因此 avg_pnl / best / worst 实际是用最后一个交易日（最大日期）的 pnl 列表、
    // 但 avg_pnl 的分母仍是总成交笔数 n。这是源实现的既有行为，必须保留。
    let tail_pnls: Vec<f64> = by_day
        .last()
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| pnls.clone());
    let avg_pnl = py_round(py_sum_f64(tail_pnls.iter().copied()) / n as f64, 2);
    let best = py_round(
        tail_pnls.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
        2,
    );
    let worst = py_round(tail_pnls.iter().cloned().fold(f64::INFINITY, f64::min), 2);
    let final_equity = py_round(equity, 2);

    let mut value = Map::new();
    value.insert("n".into(), Value::from(n as i64));
    value.insert("win_n".into(), Value::from(wins.len() as i64));
    value.insert("loss_n".into(), Value::from(losses.len() as i64));
    value.insert("win_rate".into(), Value::from(win_rate));
    value.insert("avg_pnl".into(), Value::from(avg_pnl));
    value.insert("total_pnl".into(), Value::from(total));
    value.insert("profit_factor".into(), Value::from(profit_factor));
    value.insert("max_drawdown".into(), Value::from(mdd));
    value.insert("final_equity".into(), Value::from(final_equity));
    value.insert("avg_win".into(), Value::from(avg_win));
    value.insert("avg_loss".into(), Value::from(avg_loss));
    value.insert("best".into(), Value::from(best));
    value.insert("worst".into(), Value::from(worst));
    value.insert("cum_curve".into(), Value::Array(series.clone()));

    let mut metric_pairs: Vec<(&str, String)> = vec![
        ("n", int_str(n as i64)),
        ("win_n", int_str(wins.len() as i64)),
        ("loss_n", int_str(losses.len() as i64)),
        ("win_rate", num_str(win_rate)),
        ("avg_pnl", num_str(avg_pnl)),
        ("total_pnl", num_str(total)),
        ("profit_factor", num_str(profit_factor)),
        ("max_drawdown", num_str(mdd)),
        ("final_equity", num_str(final_equity)),
        ("avg_win", num_str(avg_win)),
        ("avg_loss", num_str(avg_loss)),
        ("best", num_str(best)),
        ("worst", num_str(worst)),
        ("cum_curve", py_json_dumps(&Value::Array(series))),
    ];

    let nets: Vec<f64> = trades
        .iter()
        .filter_map(|t| t.get("pnl_net").and_then(Value::as_f64))
        .collect();
    if !nets.is_empty() {
        let nwins = nets.iter().filter(|x| **x > 0.0).count();
        let mut equity_n = 100.0_f64;
        let mut peak_n = 100.0_f64;
        let mut mdd_n = 0.0_f64;
        for (day, _) in &by_day {
            let day_nets: Vec<f64> = trades
                .iter()
                .filter(|t| {
                    t.get("pnl_net").and_then(Value::as_f64).is_some() && trade_day(t) == *day
                })
                .filter_map(|t| t.get("pnl_net").and_then(Value::as_f64))
                .collect();
            if day_nets.is_empty() {
                continue;
            }
            equity_n = py_round(
                equity_n
                    * (1.0
                        + (py_sum_f64(day_nets.iter().copied()) / day_nets.len() as f64) / 100.0),
                4,
            );
            if equity_n > peak_n {
                peak_n = equity_n;
            }
            let dd = py_round((peak_n - equity_n) / peak_n * 100.0, 2);
            if dd > mdd_n {
                mdd_n = dd;
            }
        }
        let net_n = nets.len() as i64;
        let net_win_rate = py_round(nwins as f64 / net_n as f64 * 100.0, 1);
        let net_avg = py_round(py_sum_f64(nets.iter().copied()) / net_n as f64, 3);
        let net_total = py_round(py_sum_f64(nets.iter().copied()), 2);
        let net_final = py_round(equity_n, 2);
        let net_value = serde_json::json!({
            "n": net_n,
            "win_rate": net_win_rate,
            "avg_pnl": net_avg,
            "total_pnl": net_total,
            "max_drawdown": mdd_n,
            "final_equity": net_final,
        });
        value.insert("net".into(), net_value.clone());
        let net_json = py_json_dumps_pairs(&[
            ("n", Value::from(net_n)),
            ("win_rate", Value::from(net_win_rate)),
            ("avg_pnl", Value::from(net_avg)),
            ("total_pnl", Value::from(net_total)),
            ("max_drawdown", Value::from(mdd_n)),
            ("final_equity", Value::from(net_final)),
        ]);
        metric_pairs.push(("net", net_json));
    }

    let json = format!(
        "{{{}}}",
        metric_pairs
            .iter()
            .map(|(k, v)| format!("\"{k}\": {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    );

    MetricsOut {
        value: Value::Object(value),
        json,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trade(pnl: f64, pnl_net: Option<f64>, t1: &str) -> Value {
        serde_json::json!({
            "date": t1, "t1": t1, "pnl": pnl, "pnl_net": pnl_net
        })
    }

    #[test]
    fn empty_metrics_matches_source() {
        let m = compute_metrics(&[]);
        let v = &m.value;
        assert_eq!(v["n"], 0);
        assert_eq!(v["final_equity"], 100.0);
        assert_eq!(v["cum_curve"][0]["x"], "0");
        assert!(!v.as_object().unwrap().contains_key("net"));
        assert_eq!(
            m.json,
            r#"{"n": 0, "win_n": 0, "loss_n": 0, "win_rate": 0.0, "avg_pnl": 0.0, "total_pnl": 0.0, "profit_factor": 0.0, "max_drawdown": 0.0, "final_equity": 100.0, "avg_win": 0.0, "avg_loss": 0.0, "best": 0.0, "worst": 0.0, "cum_curve": [{"x": "0", "y": 100.0}]}"#
        );
    }

    #[test]
    fn metrics_math() {
        let trades = vec![
            trade(10.0, Some(9.698), "20260105"),
            trade(-5.0, Some(-5.302), "20260105"),
            trade(5.0, Some(4.698), "20260106"),
        ];
        let m = compute_metrics(&trades);
        let v = &m.value;
        assert_eq!(v["n"], 3);
        assert_eq!(v["win_n"], 2);
        assert_eq!(v["loss_n"], 1);
        assert_eq!(v["win_rate"], 66.7);
        // 源在逐日循环中覆盖了 pnls：avg_pnl/best/worst 取最后一日 [5.0]，
        // avg_pnl 分母仍是总笔数 3。
        assert_eq!(v["avg_pnl"], 1.67);
        assert_eq!(v["best"], 5.0);
        assert_eq!(v["worst"], 5.0);
        assert_eq!(v["total_pnl"], 10.0);
        assert_eq!(v["profit_factor"], 3.0);
        // 20260105: equity = 100*(1+2.5/100)=102.5; 20260106: 102.5*1.05=107.625
        assert_eq!(v["final_equity"], 107.62);
        assert_eq!(v["cum_curve"].as_array().unwrap().len(), 2);
        assert_eq!(v["net"]["n"], 3);
    }

    #[test]
    fn kline_window_pads_around_range() {
        let (lo, hi) = kline_window("20260105", "20260106", 1).unwrap();
        assert_eq!(lo, "20251206");
        assert_eq!(hi, "20260307");
        assert!(kline_window("bad", "20260106", 1).is_err());
    }
}
