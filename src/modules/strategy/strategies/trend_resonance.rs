//! 趋势共振选股引擎（对齐 `app/strategy/trend_resonance.py`）。
use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use crate::modules::strategy::factors::{
    is_a_share, pack_meta, param_f64, param_i64, py_round, py_sum_f64, row_f64, row_str,
};
use crate::modules::strategy::repo;

const STRATEGY: &str = "trend-resonance";
const POOL_WARN: usize = 1500;
const KLINE_COLS: [&str; 6] = ["code", "date", "open", "high", "close", "volume"];

#[derive(Clone)]
struct Ind {
    ma5: Option<f64>,
    ma10: Option<f64>,
    ma20: Option<f64>,
    ma50: Option<f64>,
    ma120: Option<f64>,
    ma250: Option<f64>,
    vol_ratio: Option<f64>,
    #[allow(dead_code)]
    high120: f64,
    pct_from_high: f64,
    #[allow(dead_code)]
    ma120_slope: Option<f64>,
    ma120_up: i64,
    macd_dif: Option<f64>,
    macd_dea: Option<f64>,
    #[allow(dead_code)]
    macd_hist: Option<f64>,
    macd_dif_prev: Option<f64>,
    macd_dea_prev: Option<f64>,
    #[allow(dead_code)]
    macd_hist_prev: Option<f64>,
    pct_today: f64,
    is_red: bool,
    close: f64,
}

fn sma(vals: &[f64], n: usize) -> Option<f64> {
    if n == 0 || vals.len() < n {
        return None;
    }
    let s: f64 = py_sum_f64(vals[vals.len() - n..].iter().copied());
    Some(s / n as f64)
}

fn ema_series(vals: &[f64], n: usize) -> Vec<f64> {
    if vals.len() < n || n == 0 {
        return vec![0.0; vals.len()];
    }
    let k = 2.0 / (n as f64 + 1.0);
    let mut series = vec![0.0_f64; vals.len()];
    let init: f64 = py_sum_f64(vals[..n].iter().copied()) / n as f64;
    series[n - 1] = init;
    for i in n..vals.len() {
        series[i] = vals[i] * k + series[i - 1] * (1.0 - k);
    }
    series
}

fn pct_change(klines: &[RowMap], lookback: usize) -> Option<f64> {
    if klines.len() <= lookback {
        return None;
    }
    let prev = row_f64(&klines[klines.len() - lookback - 1], "close")?;
    let cur = row_f64(klines.last()?, "close")?;
    if prev <= 0.0 {
        return None;
    }
    Some(py_round((cur / prev - 1.0) * 100.0, 2))
}

fn compute_indicators(klines: &[RowMap]) -> Ind {
    let closes: Vec<f64> = klines
        .iter()
        .map(|r| row_f64(r, "close").unwrap_or(0.0))
        .collect();
    let volumes: Vec<f64> = klines
        .iter()
        .map(|r| row_f64(r, "volume").unwrap_or(0.0))
        .collect();
    let highs: Vec<f64> = klines
        .iter()
        .map(|r| row_f64(r, "high").unwrap_or(0.0))
        .collect();
    let n = closes.len();

    let ma5 = sma(&closes, 5);
    let ma10 = sma(&closes, 10);
    let ma20 = sma(&closes, 20);
    let ma50 = if n >= 50 { sma(&closes, 50) } else { None };
    let ma120 = if n >= 120 { sma(&closes, 120) } else { None };
    let ma250 = if n >= 250 { sma(&closes, 250) } else { None };

    // 成交量比（当日量 / 20日均量，不含当日）
    let avg_vol20 = if n > 1 {
        let slice = &volumes[n.saturating_sub(21)..n - 1];
        sma(slice, slice.len().min(20))
    } else {
        None
    };
    let vol_ratio = match avg_vol20 {
        Some(a) if a != 0.0 && a > 0.0 => Some(py_round(volumes[n - 1] / a, 2)),
        _ => None,
    };

    let lookback_len = n.min(120);
    let high120 = highs[n - lookback_len..]
        .iter()
        .fold(f64::NEG_INFINITY, |acc, v| acc.max(*v));
    let high120 = if high120 == f64::NEG_INFINITY {
        0.0
    } else {
        high120
    };
    let pct_from_high = if high120 > 0.0 {
        py_round((closes[n - 1] / high120 - 1.0) * 100.0, 2)
    } else {
        0.0
    };

    let mut ma120_vals: Vec<f64> = Vec::new();
    if n >= 135 {
        for i in 119..n {
            if let Some(v) = sma(&closes[i - 119..=i], 120) {
                ma120_vals.push(v);
            }
        }
    }
    let ma120_slope = if ma120_vals.len() >= 15 {
        let a = ma120_vals[ma120_vals.len() - 15];
        if a != 0.0 && a > 0.0 {
            Some(py_round(
                (ma120_vals[ma120_vals.len() - 1] / a - 1.0) * 100.0,
                2,
            ))
        } else {
            None
        }
    } else {
        None
    };

    let mut ma120_up: i64 = 0;
    if !ma120_vals.is_empty() {
        let start = ma120_vals.len() as i64 - 1;
        let stop = std::cmp::max(-1, ma120_vals.len() as i64 - 16);
        let mut i = start;
        while i > stop {
            let iu = i as usize;
            if i > 0
                && ma120_vals[iu] != 0.0
                && ma120_vals[iu - 1] != 0.0
                && ma120_vals[iu] >= ma120_vals[iu - 1]
            {
                ma120_up += 1;
            } else {
                break;
            }
            i -= 1;
        }
    }

    // MACD(12, 26, 9)
    let ema12 = ema_series(&closes, 12);
    let ema26 = ema_series(&closes, 26);
    let mut dif_series: Vec<f64> = Vec::new();
    for i in 25..n {
        dif_series.push(ema12[i] - ema26[i]);
    }
    let dea_series = if dif_series.len() >= 9 {
        ema_series(&dif_series, 9)
    } else {
        Vec::new()
    };
    let macd_dif = dif_series.last().copied();
    let macd_dea = dea_series.last().copied();
    let macd_hist = if !dif_series.is_empty() && !dea_series.is_empty() {
        Some(py_round(
            2.0 * (dif_series[dif_series.len() - 1] - dea_series[dea_series.len() - 1]),
            4,
        ))
    } else {
        None
    };
    let macd_dif_prev = if dif_series.len() >= 2 {
        Some(dif_series[dif_series.len() - 2])
    } else {
        None
    };
    let macd_dea_prev = if dea_series.len() >= 2 {
        Some(dea_series[dea_series.len() - 2])
    } else {
        None
    };
    let macd_hist_prev = if dif_series.len() >= 2 && dea_series.len() >= 2 {
        Some(py_round(
            2.0 * (dif_series[dif_series.len() - 2] - dea_series[dea_series.len() - 2]),
            4,
        ))
    } else {
        None
    };

    let pct_today = if n >= 2 && closes[n - 2] != 0.0 {
        py_round((closes[n - 1] / closes[n - 2] - 1.0) * 100.0, 2)
    } else {
        0.0
    };
    let last_open = row_f64(klines.last().unwrap_or(&Map::new()), "open").unwrap_or(closes[n - 1]);
    let is_red = closes[n - 1] >= last_open;

    Ind {
        ma5,
        ma10,
        ma20,
        ma50,
        ma120,
        ma250,
        vol_ratio,
        high120,
        pct_from_high,
        ma120_slope,
        ma120_up,
        macd_dif,
        macd_dea,
        macd_hist,
        macd_dif_prev,
        macd_dea_prev,
        macd_hist_prev,
        pct_today,
        is_red,
        close: closes[n - 1],
    }
}

fn truthy(v: Option<f64>) -> bool {
    v.map(|x| x != 0.0).unwrap_or(false)
}

fn trend_pass(
    ind: &Ind,
    pct20_list: &[(String, Option<f64>)],
    code: &str,
    rs_threshold: f64,
) -> bool {
    let c = ind.close;
    let (ma50, ma120, ma250) = match (ind.ma50, ind.ma120, ind.ma250) {
        (Some(a), Some(b), Some(cc)) if a != 0.0 && b != 0.0 && cc != 0.0 => (a, b, cc),
        _ => return false,
    };
    let gt = |a: f64, b: f64| a.partial_cmp(&b) == Some(std::cmp::Ordering::Greater);
    if !(gt(c, ma50) && gt(c, ma120) && gt(c, ma250)) {
        return false;
    }
    if !(gt(ma50, ma120) && gt(ma50, ma250)) {
        return false;
    }
    if !gt(ma120, ma250) {
        return false;
    }
    if ind.ma120_up < 15 {
        return false;
    }
    if ind.pct_from_high < -25.0 {
        return false;
    }
    let pct20 = pct20_list
        .iter()
        .find(|(cd, _)| cd == code)
        .and_then(|(_, v)| *v);
    match pct20 {
        Some(v) if v >= rs_threshold => {}
        _ => return false,
    }
    if !truthy(ind.vol_ratio) {
        return false;
    }
    if ind.vol_ratio.unwrap_or(0.0) < 1.0 {
        return false;
    }
    true
}

fn trend_score(ind: &Ind, klines: &[RowMap]) -> f64 {
    let mut score = 0.0_f64;
    let closes: Vec<f64> = klines
        .iter()
        .map(|r| row_f64(r, "close").unwrap_or(0.0))
        .collect();
    let n = closes.len();

    if n >= 55 {
        let ma50_5d_ago = sma(&closes[n - 55..n - 5], 50);
        if let (Some(ago), Some(now)) = (ma50_5d_ago, ind.ma50) {
            if ago != 0.0 && ago > 0.0 && now != 0.0 {
                let slope = (now / ago - 1.0) * 100.0;
                if slope > 0.3 {
                    score += 5.0;
                } else if slope > 0.0 {
                    score += 3.0;
                }
            }
        }
    }

    if let Some(ma20) = ind.ma20 {
        if ma20 != 0.0 && ma20 > 0.0 {
            let dist = (ind.close / ma20 - 1.0) * 100.0;
            if (0.0..=5.0).contains(&dist) {
                score += 4.0;
            } else if dist > 5.0 && dist <= 10.0 {
                score += 2.0;
            } else if dist < 0.0 {
                score += 1.0;
            }
        }
    }

    if (-10.0..=0.0).contains(&ind.pct_from_high) {
        score += 4.0;
    } else if (-25.0..-10.0).contains(&ind.pct_from_high) {
        score += 2.0;
    }

    if truthy(ind.vol_ratio) && ind.vol_ratio.unwrap_or(0.0) >= 1.5 {
        score += 2.0;
    }

    score.min(15.0)
}

fn detect_signal(klines: &[RowMap], ind: &Ind) -> Option<(&'static str, f64)> {
    let mut sigs: Vec<(&'static str, f64)> = Vec::new();
    if let Some(s) = check_macd_golden_cross(ind) {
        sigs.push(s);
    }
    if let Some(s) = check_ma_consolidation(ind) {
        sigs.push(s);
    }
    if let Some(s) = check_pullback_ma20(ind) {
        sigs.push(s);
    }
    if let Some(s) = check_shrink_end(ind, klines) {
        sigs.push(s);
    }
    sigs.push(("趋势确认(观察)", 60.0));
    sigs.into_iter()
        .fold(None, |best: Option<(&'static str, f64)>, cur| match best {
            None => Some(cur),
            Some(b) if cur.1 > b.1 => Some(cur),
            Some(b) => Some(b),
        })
}

fn check_macd_golden_cross(ind: &Ind) -> Option<(&'static str, f64)> {
    let dif = ind.macd_dif?;
    let dea = ind.macd_dea?;
    let dif_prev = ind.macd_dif_prev?;
    let dea_prev = ind.macd_dea_prev?;
    if dif_prev <= dea_prev && dif > dea {
        if dif > 0.0 {
            return Some(("MACD零轴上金叉", 78.0));
        }
        return Some(("MACD金叉(零轴下)", 70.0));
    }
    None
}

fn check_ma_consolidation(ind: &Ind) -> Option<(&'static str, f64)> {
    let (ma5, ma10, ma20) = (ind.ma5?, ind.ma10?, ind.ma20?);
    let top = ma5.max(ma10).max(ma20);
    let bottom = ma5.min(ma10).min(ma20);
    if bottom <= 0.0 || (top / bottom - 1.0) > 0.02 {
        return None;
    }
    if ind.close > top && ind.is_red {
        return Some(("均线粘合突破", 76.0));
    }
    None
}

fn check_pullback_ma20(ind: &Ind) -> Option<(&'static str, f64)> {
    let ma20 = ind.ma20?;
    if ma20 == 0.0 || ma20 <= 0.0 {
        return None;
    }
    let dist = (ind.close / ma20 - 1.0) * 100.0;
    if (0.0..3.0).contains(&dist) && ind.is_red {
        return Some(("回踩20均线企稳", 80.0));
    }
    None
}

fn check_shrink_end(ind: &Ind, klines: &[RowMap]) -> Option<(&'static str, f64)> {
    let n = klines.len();
    if n < 4 {
        return None;
    }
    let mut has_drop = false;
    for i in [-3i64, -2, -1] {
        let idx = (n as i64 + i) as usize;
        let prev_idx = (n as i64 + i - 1) as usize;
        let prev_c = row_f64(&klines[prev_idx], "close").unwrap_or(0.0);
        let cur_c = row_f64(&klines[idx], "close").unwrap_or(0.0);
        if prev_c > 0.0 && (cur_c / prev_c - 1.0) * 100.0 < -2.0 {
            has_drop = true;
            break;
        }
    }
    if !has_drop {
        return None;
    }
    if ind.pct_today < 1.0 {
        return None;
    }
    if !truthy(ind.vol_ratio) || ind.vol_ratio.unwrap_or(0.0) < 0.8 {
        return None;
    }
    Some(("缩量回调结束", 74.0))
}

fn lookback_start(d: &str, dates: &[String], lookback: usize) -> String {
    match dates.iter().position(|x| x == d) {
        None => d.to_string(),
        Some(idx) => dates[idx.saturating_sub(lookback.saturating_sub(1))].clone(),
    }
}

/// 构建当日候选池，返回 `{code: name}`。
async fn build_candidate_pool(
    state: &AppState,
    d: &str,
    min_amount: f64,
) -> AppResult<BTreeMap<String, String>> {
    let mut cand: BTreeMap<String, String> = BTreeMap::new();

    for x in store::get_snapshot(&state.db, d).await? {
        let name = row_str(&x, "name").unwrap_or_default().trim().to_string();
        if name.to_uppercase().starts_with("ST") || name.to_uppercase().starts_with("*ST") {
            continue;
        }
        if let Some(code) = x.get("code").and_then(Value::as_str) {
            if is_a_share(code) {
                cand.insert(code.to_string(), name);
            }
        }
    }

    for x in store::get_pool(&state.db, "limit_up", d, d).await? {
        let Some(code) = x.get("code").and_then(Value::as_str) else {
            continue;
        };
        let name = row_str(&x, "name").unwrap_or_default().trim().to_string();
        if code.is_empty()
            || name.to_uppercase().starts_with("ST")
            || name.to_uppercase().starts_with("*ST")
        {
            continue;
        }
        if !is_a_share(code) {
            continue;
        }
        cand.entry(code.to_string()).or_insert(name);
    }

    let rows = crate::db::fetch_all(
        &state.db,
        "SELECT code FROM daily_kline WHERE date=? AND amount >= ? ORDER BY amount DESC",
        &[
            crate::db::DbVal::text(d),
            crate::db::DbVal::real(min_amount),
        ],
    )
    .await?;
    for r in rows {
        if let Some(code) = r.get("code").and_then(Value::as_str) {
            if !is_a_share(code) {
                continue;
            }
            cand.entry(code.to_string()).or_default();
        }
    }

    let missing: Vec<String> = cand
        .iter()
        .filter(|(_, n)| n.is_empty())
        .map(|(c, _)| c.clone())
        .collect();
    if !missing.is_empty() {
        let names = repo::stock_name_map(&state.db, &missing).await?;
        for c in missing {
            if let Some(n) = names.get(&c) {
                if !n.is_empty() {
                    cand.insert(c, n.clone());
                }
            }
        }
    }
    Ok(cand)
}

pub async fn run(
    state: &AppState,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    let min_amount =
        param_f64(params, "min_amount", 100_000_000.0).map_err(crate::error::AppError::Other)?;
    let top_n = param_i64(params, "top_n", 30).map_err(crate::error::AppError::Other)?;
    let lookback = param_i64(params, "lookback", 250).map_err(crate::error::AppError::Other)?;
    let lookback_usize = lookback.max(0) as usize;

    let all_dates = store::trading_dates(&state.db).await?;
    let dates: Vec<String> = all_dates
        .iter()
        .filter(|d| d.as_str() >= date_from && d.as_str() <= date_to)
        .cloned()
        .collect();
    if dates.is_empty() {
        return Ok(vec![]);
    }

    let mut signals: Vec<RowMap> = Vec::new();
    for d in &dates {
        let cand_map = build_candidate_pool(state, d, min_amount).await?;
        if cand_map.is_empty() {
            continue;
        }
        let candidates: Vec<String> = cand_map.keys().cloned().collect();
        if candidates.len() > POOL_WARN {
            tracing::warn!(
                "trend_resonance {d} 候选池 {} 只(>{}),逐票查库会很慢",
                candidates.len(),
                POOL_WARN
            );
        }

        let long_win = lookback_start(d, &all_dates, lookback_usize);
        let short_win = lookback_start(d, &all_dates, lookback_usize.min(30));
        let k_long =
            repo::get_kline_series_many(&state.db, &candidates, &long_win, d, &KLINE_COLS).await?;

        let mut pct20_list: Vec<(String, Option<f64>)> = Vec::new();
        for code in &candidates {
            let klines = k_long.get(code).map(|v| v.as_slice()).unwrap_or(&[]);
            if klines.len() < 21 {
                pct20_list.push((code.clone(), None));
                continue;
            }
            let n_short = klines
                .iter()
                .filter(|r| {
                    r.get("date")
                        .and_then(Value::as_str)
                        .map(|dt| dt >= short_win.as_str())
                        .unwrap_or(false)
                })
                .count();
            pct20_list.push((
                code.clone(),
                if n_short >= 21 {
                    pct_change(klines, 20)
                } else {
                    None
                },
            ));
        }

        let mut returns: Vec<f64> = pct20_list.iter().filter_map(|(_, v)| *v).collect();
        returns.sort_by(|a, b| b.partial_cmp(a).unwrap_or(Ordering::Equal));
        let idx_cut = std::cmp::max(1, ((returns.len() as f64) * 0.3) as usize);
        let rs_threshold = if idx_cut <= returns.len() {
            returns[idx_cut - 1]
        } else {
            -99.0
        };

        for code in &candidates {
            let klines = k_long.get(code).map(|v| v.as_slice()).unwrap_or(&[]);
            if klines.is_empty() || klines.len() < 60 {
                continue;
            }
            let ind = compute_indicators(klines);
            if !trend_pass(&ind, &pct20_list, code, rs_threshold) {
                continue;
            }
            let trend_bonus = trend_score(&ind, klines);
            let Some((mode, base)) = detect_signal(klines, &ind) else {
                continue;
            };
            let score = py_round(base + trend_bonus, 1).min(100.0);
            let name = cand_map.get(code).cloned().unwrap_or_default();
            let ma50_v: Value = match ind.ma50 {
                Some(v) if v != 0.0 => Value::from(py_round(v, 2)),
                _ => Value::Null,
            };
            let ma120_v: Value = match ind.ma120 {
                Some(v) if v != 0.0 => Value::from(py_round(v, 2)),
                _ => Value::Null,
            };
            let ma250_v: Value = match ind.ma250 {
                Some(v) if v != 0.0 => Value::from(py_round(v, 2)),
                _ => Value::Null,
            };
            let vol_ratio_v: Value = match ind.vol_ratio {
                Some(v) if v != 0.0 => Value::from(py_round(v, 2)),
                _ => Value::Null,
            };
            let macd_dif_v: Value = ind
                .macd_dif
                .map(|v| Value::from(py_round(v, 4)))
                .unwrap_or(Value::Null);
            let macd_dea_v: Value = ind
                .macd_dea
                .map(|v| Value::from(py_round(v, 4)))
                .unwrap_or(Value::Null);
            let meta_json = pack_meta(&[
                (
                    "trend_bonus",
                    if trend_bonus >= 15.0 {
                        Value::from(15i64)
                    } else {
                        Value::from(py_round(trend_bonus, 1))
                    },
                ),
                ("ma50", ma50_v),
                ("ma120", ma120_v),
                ("ma250", ma250_v),
                ("pct_from_high", Value::from(py_round(ind.pct_from_high, 2))),
                ("vol_ratio", vol_ratio_v),
                ("macd_dif", macd_dif_v),
                ("macd_dea", macd_dea_v),
            ]);

            let mut m = Map::new();
            m.insert("date".into(), Value::from(d.as_str()));
            m.insert("code".into(), Value::from(code.as_str()));
            m.insert("name".into(), Value::from(name));
            m.insert("strategy".into(), Value::from(STRATEGY));
            m.insert("mode".into(), Value::from(mode));
            m.insert("score".into(), Value::from(score));
            let last_k = klines.last();
            let price_v = last_k
                .and_then(|k| {
                    row_f64(k, "raw_close")
                        .filter(|v| *v != 0.0)
                        .or_else(|| row_f64(k, "close"))
                })
                .unwrap_or(0.0);
            m.insert("price".into(), Value::from(price_v));
            m.insert("meta_json".into(), Value::from(meta_json));
            signals.push(m);
        }
    }

    Ok(super::dedup_top_n(signals, top_n, dates.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(close: f64, open: f64) -> RowMap {
        let mut m = Map::new();
        m.insert("close".into(), Value::from(close));
        m.insert("open".into(), Value::from(open));
        m.insert("high".into(), Value::from(close.max(open)));
        m.insert("volume".into(), Value::from(1000.0));
        m
    }

    #[test]
    fn sma_and_ema() {
        assert_eq!(sma(&[1.0, 2.0, 3.0], 2), Some(2.5));
        assert_eq!(sma(&[1.0], 2), None);
        let ema = ema_series(&[1.0, 2.0, 3.0, 4.0], 3);
        assert_eq!(ema[0], 0.0);
        assert_eq!(ema[2], 2.0);
        assert!((ema[3] - (4.0 * 0.5 + 2.0 * 0.5)).abs() < 1e-12);
        assert_eq!(ema_series(&[1.0, 2.0], 3), vec![0.0, 0.0]);
    }

    #[test]
    fn pullback_signal_and_shrink_end() {
        let mut ind = Ind {
            ma5: Some(10.0),
            ma10: Some(10.0),
            ma20: Some(10.0),
            ma50: None,
            ma120: None,
            ma250: None,
            vol_ratio: Some(1.0),
            high120: 12.0,
            pct_from_high: -1.0,
            ma120_slope: None,
            ma120_up: 0,
            macd_dif: None,
            macd_dea: None,
            macd_hist: None,
            macd_dif_prev: None,
            macd_dea_prev: None,
            macd_hist_prev: None,
            pct_today: 1.5,
            is_red: true,
            close: 10.2,
        };
        assert_eq!(check_pullback_ma20(&ind), Some(("回踩20均线企稳", 80.0)));
        ind.is_red = false;
        assert_eq!(check_pullback_ma20(&ind), None);

        let kl = vec![
            bar(10.0, 10.0),
            bar(10.5, 10.0),
            bar(10.0, 10.4),
            bar(10.2, 10.0),
        ];
        ind.pct_today = 1.5;
        ind.vol_ratio = Some(1.0);
        assert_eq!(check_shrink_end(&ind, &kl), Some(("缩量回调结束", 74.0)));
        ind.pct_today = 0.5;
        assert_eq!(check_shrink_end(&ind, &kl), None);
    }
}
