//! 游戏引擎：统计、结算、买卖执行、快照（对齐 `app/routers/game.py` 的纯逻辑部分）。
use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

use super::store;

pub const FEE_RATE: f64 = 0.00025; // 佣金 万2.5（双向）
pub const STAMP_RATE: f64 = 0.0005; // 卖出印花税 0.05%（单边）
pub const HIDDEN: &str = "■■■■";

pub fn clamp(v: i64, lo: i64, hi: i64) -> i64 {
    v.max(lo).min(hi)
}

pub fn round_to(x: f64, digits: i32) -> f64 {
    crate::modules::common::py_round(x, digits)
}
pub fn round2(x: f64) -> f64 {
    round_to(x, 2)
}
pub fn round3(x: f64) -> f64 {
    round_to(x, 3)
}

pub fn f(row: &RowMap, k: &str) -> f64 {
    match row.get(k) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}
pub fn opt_f(row: &RowMap, k: &str) -> Option<f64> {
    match row.get(k) {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}
pub fn i(row: &RowMap, k: &str) -> i64 {
    match row.get(k) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|x| x as i64))
            .unwrap_or(0),
        _ => 0,
    }
}
pub fn s(row: &RowMap, k: &str) -> String {
    row.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}
pub fn truthy(row: &RowMap, k: &str) -> bool {
    match row.get(k) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(true),
        Some(Value::String(x)) => !x.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

pub fn verdict_stats(steps: &[RowMap]) -> Map<String, Value> {
    let mut total = 0i64;
    let mut correct = 0i64;
    let mut max_streak = 0i64;
    let mut cur = 0i64;
    for st in steps {
        if s(st, "action") != "predict" || st.get("hit").map(Value::is_null).unwrap_or(true) {
            continue;
        }
        total += 1;
        if truthy(st, "hit") {
            correct += 1;
            cur += 1;
            max_streak = max_streak.max(cur);
        } else {
            cur = 0;
        }
    }
    let mut last_streak = 0i64;
    for st in steps.iter().rev() {
        if s(st, "action") != "predict" || st.get("hit").map(Value::is_null).unwrap_or(true) {
            break;
        }
        if truthy(st, "hit") {
            last_streak += 1;
        } else {
            break;
        }
    }
    Map::from_iter([
        ("style".to_string(), json!("verdict")),
        ("total".to_string(), json!(total)),
        ("correct".to_string(), json!(correct)),
        (
            "hit_rate".to_string(),
            json!(if total > 0 {
                round2(correct as f64 * 100.0 / total as f64)
            } else {
                0.0
            }),
        ),
        ("max_streak".to_string(), json!(max_streak)),
        ("last_streak".to_string(), json!(last_streak)),
    ])
}

pub fn trade_stats(steps: &[RowMap], trades: &[RowMap], capital: f64) -> Map<String, Value> {
    let mut assets: Vec<f64> = vec![capital];
    assets.extend(steps.iter().filter_map(|x| opt_f(x, "assets")));
    let mut peak = assets.first().copied().unwrap_or(capital);
    let mut mdd = 0.0f64;
    for v in &assets {
        peak = peak.max(*v);
        if peak > 0.0 {
            mdd = mdd.max((peak - v) / peak * 100.0);
        }
    }
    let final_assets = assets.last().copied().unwrap_or(capital);
    let ret = if capital != 0.0 {
        (final_assets / capital - 1.0) * 100.0
    } else {
        0.0
    };
    let wins = trades.iter().filter(|t| f(t, "pnl") > 0.0).count();
    Map::from_iter([
        ("style".to_string(), json!("trade")),
        ("ret_pct".to_string(), json!(round2(ret))),
        (
            "total_pnl".to_string(),
            json!(round2(final_assets - capital)),
        ),
        ("final_assets".to_string(), json!(round2(final_assets))),
        ("max_drawdown".to_string(), json!(round2(mdd))),
        ("trade_count".to_string(), json!(trades.len())),
        ("win_trades".to_string(), json!(wins)),
        (
            "win_rate".to_string(),
            json!(if trades.is_empty() {
                0.0
            } else {
                round2(wins as f64 * 100.0 / trades.len() as f64)
            }),
        ),
        ("total".to_string(), json!(trades.len())),
        ("correct".to_string(), json!(wins)),
    ])
}

pub fn benchmark_buy_pnl(
    shares: i64,
    ref_price: f64,
    last: f64,
    capital: f64,
    buy_fee: f64,
) -> f64 {
    let _ = capital;
    let gross = shares as f64 * last;
    let sell_fee = round2(gross * (FEE_RATE + STAMP_RATE));
    let proceeds = round2(gross - sell_fee);
    round2(proceeds - (shares as f64 * ref_price + buy_fee))
}

/// 同期买入持有基准：与玩家从可交易第一根（第 warm_start 根）同价买持有到底。
pub fn benchmark_ret(bars: &[RowMap], warm_start: i64, capital: f64) -> Map<String, Value> {
    let hi = if bars.is_empty() {
        1
    } else {
        bars.len() as i64 - 1
    };
    let idx = clamp(warm_start, 1, hi);
    let ref_price = bars.get(idx as usize).map(|b| f(b, "close"));
    let last = bars.last().map(|b| f(b, "close"));
    let (Some(ref_price), Some(last)) = (ref_price, last) else {
        return Map::from_iter([
            ("bench_ret_pct".to_string(), Value::Null),
            ("bench_pnl".to_string(), Value::Null),
        ]);
    };
    if ref_price == 0.0 || last == 0.0 {
        return Map::from_iter([
            ("bench_ret_pct".to_string(), Value::Null),
            ("bench_pnl".to_string(), Value::Null),
        ]);
    }
    let bench_ret = (last / ref_price - 1.0) * 100.0;
    let bench_shares = (capital / (ref_price * 100.0 * (1.0 + FEE_RATE))) as i64 * 100;
    let bench_fee = bench_shares as f64 * ref_price * FEE_RATE;
    let bench_pnl = if bench_shares != 0 {
        Value::from(benchmark_buy_pnl(
            bench_shares,
            ref_price,
            last,
            capital,
            bench_fee,
        ))
    } else {
        Value::Null
    };
    Map::from_iter([
        ("bench_ret_pct".to_string(), json!(round2(bench_ret))),
        ("bench_pnl".to_string(), bench_pnl),
    ])
}

// ---------------------------------------------------------------- 交易执行
pub async fn execute_buy(
    state: &AppState,
    sid: i64,
    session: &mut RowMap,
    price: f64,
    day: i64,
    bars: &[RowMap],
) -> AppResult<()> {
    let cash = f(session, "cash");
    let shares = (cash / (price * 100.0 * (1.0 + FEE_RATE))) as i64 * 100;
    if shares <= 0 {
        return Err(AppError::bad_request("现金不足，买不了 1 手"));
    }
    let cost = shares as f64 * price;
    let fee = round2(cost * FEE_RATE);
    session.insert("position".into(), json!(shares));
    session.insert("cost_basis".into(), json!(round2(cost + fee)));
    let new_cash = round2(cash - cost - fee);
    session.insert("cash".into(), json!(new_cash));
    let date = bars
        .get(day as usize)
        .map(|b| b.get("date").cloned().unwrap_or(Value::Null));
    let realized = round2(f(session, "realized"));
    let fields: Vec<(&str, Value)> = vec![
        ("date", date.unwrap_or(Value::Null)),
        ("close", json!(price)),
        ("action", json!("trade")),
        ("position", json!(shares)),
        ("cash", json!(new_cash)),
        ("assets", json!(round2(new_cash + shares as f64 * price))),
        ("realized", json!(realized)),
    ];
    store::add_step(state, sid, day, &fields).await
}

pub async fn execute_sell(
    state: &AppState,
    sid: i64,
    session: &mut RowMap,
    price: f64,
    day: i64,
    date_str: &str,
) -> AppResult<()> {
    let shares = i(session, "position");
    if shares <= 0 {
        return Err(AppError::bad_request("当前无持仓"));
    }
    let gross = shares as f64 * price;
    let fee = round2(gross * (FEE_RATE + STAMP_RATE));
    let proceeds = round2(gross - fee);
    let cost_basis = f(session, "cost_basis");
    let buy_price = cost_basis / shares as f64;
    let pnl = round2(proceeds - cost_basis);
    session.insert("position".into(), json!(0));
    let new_cash = round2(f(session, "cash") + proceeds);
    session.insert("cash".into(), json!(new_cash));
    session.insert("cost_basis".into(), json!(0.0));
    let realized = round2(f(session, "realized") + pnl);
    session.insert("realized".into(), json!(realized));

    let mut buy_date: Option<String> = None;
    let mut prev_pos = 0i64;
    for st in store::get_steps(state, sid).await? {
        let pos = i(&st, "position");
        if pos > 0 && prev_pos == 0 {
            buy_date = st.get("date").and_then(Value::as_str).map(str::to_string);
        }
        prev_pos = pos;
    }
    let pnl_pct = round2(pnl * 100.0 / (shares as f64 * buy_price));
    store::add_trade(
        state,
        sid,
        buy_date.as_deref(),
        date_str,
        round3(buy_price),
        round3(price),
        shares,
        pnl,
        pnl_pct,
    )
    .await?;
    let fields: Vec<(&str, Value)> = vec![
        ("date", json!(date_str)),
        ("close", json!(price)),
        ("action", json!("trade")),
        ("position", json!(0)),
        ("cash", json!(new_cash)),
        ("assets", json!(new_cash)),
        ("realized", json!(realized)),
    ];
    store::add_step(state, sid, day, &fields).await
}

pub async fn finish(
    state: &AppState,
    sid: i64,
    session: &mut RowMap,
    bars: &[RowMap],
) -> AppResult<()> {
    let capital = f(session, "capital");
    if s(session, "style") == "trade" && i(session, "position") > 0 && !bars.is_empty() {
        let last = bars.last().cloned().unwrap_or_default();
        execute_sell(
            state,
            sid,
            session,
            f(&last, "close"),
            bars.len() as i64 - 1,
            &s(&last, "date"),
        )
        .await?;
    }
    let steps = store::get_steps(state, sid).await?;
    let trades = store::get_trades(state, sid).await?;
    let (st, final_assets, final_ret) = if s(session, "style") == "trade" {
        let mut st = trade_stats(&steps, &trades, capital);
        let ws = clamp(i(session, "warm_start"), 1, bars.len() as i64);
        for (k, v) in benchmark_ret(bars, ws, capital) {
            st.insert(k, v);
        }
        let excess = match (
            st.get("bench_ret_pct").and_then(Value::as_f64),
            st.get("ret_pct").and_then(Value::as_f64),
        ) {
            (Some(b), Some(r)) => Value::from(round2(r - b)),
            _ => Value::Null,
        };
        st.insert("excess_pct".into(), excess);
        let fa = st.get("final_assets").cloned().unwrap_or(Value::Null);
        let fr = st.get("ret_pct").cloned().unwrap_or(Value::Null);
        (st, fa, fr)
    } else {
        let st = verdict_stats(&steps);
        let fa = Value::from(st.get("total").and_then(Value::as_i64).unwrap_or(0) as f64);
        let fr = st.get("hit_rate").cloned().unwrap_or(Value::Null);
        (st, fa, fr)
    };
    let metrics = serde_json::to_string(&Value::Object(st)).unwrap_or_else(|_| "{}".into());
    store::update_session(
        state,
        sid,
        &[
            ("status", crate::db::DbVal::text("finished")),
            ("final_assets", crate::db::DbVal::from_json(&final_assets)),
            ("final_ret_pct", crate::db::DbVal::from_json(&final_ret)),
            ("metrics_json", crate::db::DbVal::text(metrics)),
            (
                "finished_at",
                crate::db::DbVal::text(crate::time::now_iso_secs()),
            ),
        ],
    )
    .await
}

// ---------------------------------------------------------------- 快照
pub fn bar_without_date(b: &RowMap) -> Value {
    let mut out = b.clone();
    out.insert("date".into(), Value::from(""));
    out.insert("amount".into(), Value::Null);
    Value::Object(out)
}

pub async fn snapshot(
    state: &AppState,
    session: &RowMap,
    bars: &[RowMap],
    visible: i64,
) -> AppResult<Value> {
    let sid = i(session, "id");
    let steps = store::get_steps(state, sid).await?;
    let trades = store::get_trades(state, sid).await?;
    let style = {
        let v = s(session, "style");
        if v.is_empty() {
            "verdict".to_string()
        } else {
            v
        }
    };
    let mut stats = if style == "trade" {
        let mut st = trade_stats(&steps, &trades, f(session, "capital"));
        if s(session, "status") == "finished" {
            let ws = clamp(i(session, "warm_start").max(1), 1, bars.len() as i64);
            for (k, v) in benchmark_ret(bars, ws, f(session, "capital")) {
                st.insert(k, v);
            }
            if let (Some(b), Some(r)) = (
                st.get("bench_ret_pct").and_then(Value::as_f64),
                st.get("ret_pct").and_then(Value::as_f64),
            ) {
                st.insert("excess_pct".into(), Value::from(round2(r - b)));
            }
        }
        st
    } else {
        verdict_stats(&steps)
    };
    stats.insert(
        "style".into(),
        stats.get("style").cloned().unwrap_or(Value::Null),
    );

    let cur = clamp(visible, 1, bars.len() as i64);
    let cur_close = bars
        .get((cur - 1) as usize)
        .and_then(|b| b.get("close").cloned());
    let blind = truthy(session, "blind");
    let live = s(session, "status") == "active";
    let hidden = blind && live;
    let shown_code = if hidden {
        HIDDEN.to_string()
    } else {
        s(session, "code")
    };
    let shown_name = if hidden {
        HIDDEN.to_string()
    } else {
        s(session, "name")
    };
    let visible_bars: Vec<Value> = if hidden {
        bars[..cur as usize].iter().map(bar_without_date).collect()
    } else {
        bars[..cur as usize]
            .iter()
            .map(|b| Value::Object(b.clone()))
            .collect()
    };
    Ok(json!({
        "session": session,
        "bars": visible_bars,
        "bar_count": visible_bars.len(),
        "visible": cur,
        "steps": steps,
        "trades": trades,
        "stats": stats,
        "status": s(session, "status"),
        "current_close": cur_close.unwrap_or(Value::Null),
        "blind": blind,
        "shown_code": shown_code,
        "shown_name": shown_name,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(pairs: &[(&str, Value)]) -> RowMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn clamp_bounds() {
        assert_eq!(clamp(0, 1, 5), 1);
        assert_eq!(clamp(9, 1, 5), 5);
        assert_eq!(clamp(3, 1, 5), 3);
    }

    #[test]
    fn verdict_counts_hits_and_streaks() {
        let steps = vec![
            step(&[("action", json!("predict")), ("hit", json!(1))]),
            step(&[("action", json!("predict")), ("hit", json!(0))]),
            step(&[("action", json!("predict")), ("hit", json!(1))]),
            step(&[("action", json!("predict")), ("hit", json!(1))]),
            step(&[("action", json!("trade"))]),
        ];
        let m = verdict_stats(&steps);
        assert_eq!(m["total"], 4);
        assert_eq!(m["correct"], 3);
        assert_eq!(m["hit_rate"], 75.0);
        assert_eq!(m["max_streak"], 2);
        assert_eq!(m["last_streak"], 0); // 最后一根是 trade，源实现直接 break
    }

    #[test]
    fn trade_metrics_and_benchmark() {
        let steps = vec![
            step(&[("assets", json!(100_000.0))]),
            step(&[("assets", json!(120_000.0))]),
            step(&[("assets", json!(90_000.0))]),
        ];
        let trades = vec![
            step(&[("pnl", json!(10.0))]),
            step(&[("pnl", json!(-5.0))]),
            step(&[("pnl", json!(0.0))]),
        ];
        let m = trade_stats(&steps, &trades, 100_000.0);
        assert_eq!(m["final_assets"], 90_000.0);
        assert_eq!(m["ret_pct"], -10.0);
        assert_eq!(m["max_drawdown"], 25.0);
        assert_eq!(m["win_trades"], 1);
        assert_eq!(m["win_rate"], 33.33);

        let mut bars: Vec<RowMap> = (0..5)
            .map(|k| step(&[("close", json!(10.0 + k as f64))]))
            .collect();
        bars[0].insert("date".into(), json!("20260101"));
        let b = benchmark_ret(&bars, 1, 100_000.0);
        assert_eq!(b["bench_ret_pct"], 27.27); // (14/11-1)*100
        assert!(b["bench_pnl"].as_f64().unwrap() > 0.0);
    }
}
