//! ma-break：MA20 放量突破 · 缩量小阳线入场（对齐 `app/strategy/ma_break.py`）。
use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use crate::modules::strategy::factors::{
    is_st, is_tradable_board, limit_pct, pack_meta, param_f64, param_i64, py_round, py_sum_f64,
    row_f64, row_text,
};
use crate::modules::strategy::repo;

const STRATEGY: &str = "ma-break";
const MODE_BUY: &str = "MA20突破·放量标准";
const MODE_STRONG: &str = "MA20突破·放量偏大";
const MODE_WEAK: &str = "MA20突破·量能不足(回避)";
const MODE_OVER: &str = "MA20突破·放量过头(回避)";

struct BreakInfo {
    mode: &'static str,
    score: f64,
    tradeable: bool,
    vol_ratio: f64,
    side: &'static str,
    pre_gain: f64,
}

fn break_signal(
    code: &str,
    t_d: &str,
    kl: &[RowMap],
    pos: &HashMap<String, usize>,
    ma_days: usize,
    min_vol: f64,
    max_vol: f64,
) -> Option<BreakInfo> {
    let i = *pos.get(t_d)?;
    if i < ma_days + 5 {
        return None;
    }
    let cur = &kl[i];
    let prev = &kl[i - 1];
    let prev_close = row_f64(prev, "close").unwrap_or(0.0);
    if prev_close <= 0.0 {
        return None;
    }
    let cur_close = row_f64(cur, "close").unwrap_or(0.0);
    let lmt = limit_pct(code, "");
    let pct = (cur_close / prev_close - 1.0) * 100.0;
    if pct < lmt - 0.4 {
        return None;
    }
    let closes: Vec<f64> = kl[..=i]
        .iter()
        .map(|r| row_f64(r, "close").unwrap_or(0.0))
        .collect();
    let ma_pre: f64 = py_sum_f64(closes[i - ma_days..i].iter().copied()) / ma_days as f64;
    let ma_now: f64 = py_sum_f64(closes[i - ma_days + 1..=i].iter().copied()) / ma_days as f64;
    if !(prev_close < ma_pre && cur_close >= ma_now) {
        return None;
    }

    let vols: Vec<f64> = kl[i - 5..i]
        .iter()
        .map(|r| row_f64(r, "volume").unwrap_or(0.0))
        .collect();
    let avg5 = if vols.iter().all(|v| *v != 0.0) && vols.len() == 5 {
        py_sum_f64(vols.iter().copied()) / 5.0
    } else {
        0.0
    };
    let cur_vol = row_f64(cur, "volume").unwrap_or(0.0);
    if avg5 <= 0.0 || cur_vol <= 0.0 {
        return None;
    }
    let vr = cur_vol / avg5;

    let c20 = row_f64(&kl[i.saturating_sub(20)], "close").unwrap_or(0.0);
    let pre_gain = if c20 != 0.0 {
        (cur_close / c20 - 1.0) * 100.0
    } else {
        0.0
    };
    let side = if pre_gain >= 5.0 {
        "右侧(前20涨)"
    } else {
        "平地(前20平)"
    };

    let (mode, mut sc, trad): (&'static str, f64, bool) = if vr < min_vol {
        (MODE_WEAK, 30.0, false)
    } else if vr >= max_vol {
        (MODE_OVER, 40.0, false)
    } else if vr < 4.0 {
        (MODE_BUY, 60.0, true)
    } else {
        (MODE_STRONG, 64.0, true)
    };
    if trad && side == "右侧(前20涨)" {
        sc = py_round((sc + 8.0).min(100.0), 1);
    }

    Some(BreakInfo {
        mode,
        score: sc,
        tradeable: trad,
        vol_ratio: vr,
        side,
        pre_gain,
    })
}

/// kl[i] 是否为「缩量小阳线」（收>开、涨幅 0.3%~3%、量 ≤ 前5日均量）。
fn is_shrink_yang(kl: &[RowMap], i: usize) -> bool {
    if i < 5 {
        return false;
    }
    let cur = &kl[i];
    let open = row_f64(cur, "open").unwrap_or(0.0);
    if open <= 0.0 {
        return false;
    }
    let close = row_f64(cur, "close").unwrap_or(0.0);
    let yg = close / open - 1.0;
    if close <= open || !(0.003..=0.03).contains(&yg) {
        return false;
    }
    let avg5: f64 = py_sum_f64(
        kl[i - 5..i]
            .iter()
            .map(|r| row_f64(r, "volume").unwrap_or(0.0)),
    ) / 5.0;
    if avg5 <= 0.0 {
        return false;
    }
    row_f64(cur, "volume").unwrap_or(0.0) <= avg5
}

pub async fn run(
    state: &AppState,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    let ma_days_i = param_i64(params, "ma_days", 20).map_err(crate::error::AppError::Other)?;
    let min_vol = param_f64(params, "min_vol", 3.0).map_err(crate::error::AppError::Other)?;
    let max_vol = param_f64(params, "max_vol", 6.0).map_err(crate::error::AppError::Other)?;
    let look_i = param_i64(params, "look", 10).map_err(crate::error::AppError::Other)?;
    let top_n = param_i64(params, "top_n", 30).map_err(crate::error::AppError::Other)?;
    let ma_days = ma_days_i.max(0) as usize;
    let look = look_i.max(0) as usize;

    let all_dates = store::trading_dates(&state.db).await?;
    let dates: Vec<String> = all_dates
        .iter()
        .filter(|d| d.as_str() >= date_from && d.as_str() <= date_to)
        .cloned()
        .collect();
    if dates.is_empty() {
        return Ok(vec![]);
    }

    let i0 = all_dates.iter().position(|x| x == &dates[0]).unwrap_or(0);
    let i_end = all_dates
        .iter()
        .position(|x| x == dates.last().unwrap())
        .unwrap_or(all_dates.len().saturating_sub(1));
    let win_start = all_dates[i0.saturating_sub(look)].clone();
    let win_end = all_dates[(i_end + look + 1).min(all_dates.len() - 1)].clone();

    // code -> [(涨停日, row)]，保持首次出现顺序
    let mut lu_order: Vec<String> = Vec::new();
    let mut lu_map: HashMap<String, Vec<(String, RowMap)>> = HashMap::new();
    for dx in &all_dates {
        if dx.as_str() >= win_start.as_str() && dx.as_str() <= win_end.as_str() {
            for x in store::get_pool(&state.db, "limit_up", dx, dx).await? {
                let code = x.get("code").and_then(Value::as_str).unwrap_or("");
                if is_tradable_board(code) && !is_st(x.get("name").and_then(Value::as_str)) {
                    if !lu_map.contains_key(code) {
                        lu_order.push(code.to_string());
                    }
                    lu_map
                        .entry(code.to_string())
                        .or_default()
                        .push((dx.clone(), x));
                }
            }
        }
    }
    if lu_map.is_empty() {
        return Ok(vec![]);
    }

    let mut codes: Vec<String> = lu_map.keys().cloned().collect();
    codes.sort();
    let kline_start = all_dates[i0.saturating_sub(look + 40)].clone();
    let kline_map = repo::get_kline_series_many(
        &state.db,
        &codes,
        &kline_start,
        &win_end,
        &["code", "date", "open", "high", "low", "close", "volume"],
    )
    .await?;
    let mut pos_of: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for (code, kl) in &kline_map {
        if !kl.is_empty() {
            let mut pos = HashMap::new();
            for (i, r) in kl.iter().enumerate() {
                if let Some(dt) = r.get("date").and_then(Value::as_str) {
                    pos.insert(dt.to_string(), i);
                }
            }
            pos_of.insert(code.clone(), pos);
        }
    }

    let end_date = dates.last().cloned().unwrap_or_default();
    let mut signals: Vec<RowMap> = Vec::new();
    for code in &lu_order {
        let Some(ups) = lu_map.get(code) else {
            continue;
        };
        let kl = kline_map.get(code).map(|v| v.as_slice()).unwrap_or(&[]);
        if kl.is_empty() {
            continue;
        }
        let Some(pos) = pos_of.get(code) else {
            continue;
        };
        for (up_d, up_row) in ups {
            let Some(brk) = break_signal(code, up_d, kl, pos, ma_days, min_vol, max_vol) else {
                continue;
            };
            let Some(&bi) = pos.get(up_d) else {
                continue;
            };
            for a in 1..=look {
                if bi + a >= kl.len() {
                    break;
                }
                let d_row = &kl[bi + a];
                let d = row_text(d_row, "date");
                if d.as_str() < date_from || d.as_str() > end_date.as_str() {
                    continue;
                }
                if !is_shrink_yang(kl, bi + a) {
                    continue;
                }
                let open = row_f64(d_row, "open").unwrap_or(0.0);
                let close = row_f64(d_row, "close").unwrap_or(0.0);
                let meta_json = pack_meta(&[
                    ("break_date", Value::from(up_d.as_str())),
                    ("vol_ratio", Value::from(py_round(brk.vol_ratio, 2))),
                    ("side", Value::from(brk.side)),
                    ("pre_gain", Value::from(py_round(brk.pre_gain, 2))),
                    ("pull_days", Value::from(a as i64)),
                    (
                        "pct",
                        Value::from(py_round((close / open - 1.0) * 100.0, 2)),
                    ),
                    (
                        "confirm",
                        Value::from(
                            "突破后缩量小阳确认即可介入；跌破小阳低点或 MA20 止损，持有 4 个交易日左右分批了结。",
                        ),
                    ),
                ]);
                let mut m = Map::new();
                m.insert("date".into(), Value::from(d));
                m.insert("code".into(), Value::from(code.as_str()));
                m.insert(
                    "name".into(),
                    up_row.get("name").cloned().unwrap_or(Value::Null),
                );
                m.insert("strategy".into(), Value::from(STRATEGY));
                m.insert("mode".into(), Value::from(brk.mode));
                let price_v = d_row
                    .get("raw_close")
                    .filter(|v| !v.is_null() && v.as_f64().map(|x| x != 0.0).unwrap_or(true))
                    .cloned()
                    .or_else(|| d_row.get("close").cloned())
                    .unwrap_or(Value::Null);
                m.insert("price".into(), price_v);
                m.insert("score".into(), Value::from(brk.score));
                m.insert("tradeable".into(), Value::from(brk.tradeable));
                m.insert("meta_json".into(), Value::from(meta_json));
                signals.push(m);
                break;
            }
        }
    }

    if top_n == 0 {
        return Ok(signals);
    }
    Ok(super::dedup_top_n(
        signals,
        top_n,
        std::cmp::max(1, dates.len()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(o: f64, c: f64, v: f64) -> RowMap {
        let mut m = Map::new();
        m.insert("open".into(), Value::from(o));
        m.insert("close".into(), Value::from(c));
        m.insert("volume".into(), Value::from(v));
        m
    }

    #[test]
    fn shrink_yang_rules() {
        let kl = vec![
            bar(10.0, 10.0, 100.0),
            bar(10.0, 10.0, 100.0),
            bar(10.0, 10.0, 100.0),
            bar(10.0, 10.0, 100.0),
            bar(10.0, 10.0, 100.0),
            bar(10.0, 10.2, 90.0),
        ];
        assert!(is_shrink_yang(&kl, 5));
        let mut kl2 = kl.clone();
        kl2[5] = bar(10.0, 10.1, 90.0);
        assert!(is_shrink_yang(&kl2, 5)); // 1% 在 0.3~3%
        let mut kl3 = kl.clone();
        kl3[5] = bar(10.0, 10.2, 101.0);
        assert!(!is_shrink_yang(&kl3, 5)); // 量超过均量
        let mut kl4 = kl.clone();
        kl4[5] = bar(10.2, 10.1, 90.0);
        assert!(!is_shrink_yang(&kl4, 5)); // 收阴
        assert!(!is_shrink_yang(&kl, 4));
    }

    #[test]
    fn break_signal_basic() {
        let mut kl: Vec<RowMap> = Vec::new();
        // 回调走势：前收(10.0) 低于 MA20(约 10.5)，随后涨停突破
        for i in 0..25 {
            let c = 11.0 - i as f64 * (1.0 / 24.0);
            kl.push(bar(c, c, 100.0));
        }
        // 第 26 根涨停突破，量比 4 倍
        kl.push(bar(10.0, 11.0, 400.0));
        for (i, r) in kl.iter_mut().enumerate() {
            r.insert("date".into(), Value::from(format!("202601{:02}", i + 1)));
        }
        let mut pos = HashMap::new();
        for (i, r) in kl.iter().enumerate() {
            pos.insert(row_text(r, "date"), i);
        }
        let t_d = row_text(&kl[25], "date");
        let brk = break_signal("600000", &t_d, &kl, &pos, 20, 3.0, 6.0);
        assert!(brk.is_some());
        let brk = brk.unwrap();
        assert_eq!(brk.mode, MODE_STRONG);
        assert!(brk.tradeable);
    }
}
