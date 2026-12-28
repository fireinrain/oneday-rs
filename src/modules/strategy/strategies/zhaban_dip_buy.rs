//! zhaban-dip-buy 涨停炸板次日低吸引擎（对齐 `app/strategy/zhaban_dip_buy.py`）。
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use crate::modules::strategy::factors::{
    is_st, is_tradable_board, pack_meta, param_bool, param_f64, param_i64, param_opt_f64,
    py_float_str, py_round, py_sum_f64, row_f64, row_str, seal_time_seconds,
};
use crate::modules::strategy::negative_list::negative_check;
use crate::modules::strategy::repo;

const STRATEGY: &str = "zhaban-dip-buy";
const EARLY_SEAL_SEC: i64 = 65 * 60;
const VERY_EARLY_SEAL_SEC: i64 = 30 * 60;
const LATE_SEAL_SEC: i64 = 4 * 3600 + 35 * 60;

fn prev_boards(
    code: &str,
    d: &str,
    lu_codes_d: &HashMap<String, HashSet<String>>,
    all_idx: &HashMap<String, usize>,
    all_dates: &[String],
) -> i64 {
    let Some(&i) = all_idx.get(d) else {
        return 0;
    };
    let mut j = i as i64 - 1;
    let mut n = 0i64;
    while j >= 0 {
        let day = &all_dates[j as usize];
        if lu_codes_d
            .get(day)
            .map(|set| set.contains(code))
            .unwrap_or(false)
        {
            n += 1;
            j -= 1;
        } else {
            break;
        }
    }
    n
}

fn py_percent0(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

pub async fn run(
    state: &AppState,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    let min_amount =
        param_f64(params, "min_amount", 100_000_000.0).map_err(crate::error::AppError::Other)?;
    let pct_min = param_f64(params, "pct_min", 2.0).map_err(crate::error::AppError::Other)?;
    let _break_max = param_i64(params, "break_max", 2).map_err(crate::error::AppError::Other)?;
    let board_max = param_i64(params, "board_max", 2).map_err(crate::error::AppError::Other)?;
    let t_min = param_f64(params, "t_min", 3.0).map_err(crate::error::AppError::Other)?;
    let t_max = param_f64(params, "t_max", 25.0).map_err(crate::error::AppError::Other)?;
    let early_seal =
        param_i64(params, "early_seal", EARLY_SEAL_SEC).map_err(crate::error::AppError::Other)?;
    let late_seal =
        param_i64(params, "late_seal", LATE_SEAL_SEC).map_err(crate::error::AppError::Other)?;
    let require_above_vwap = param_bool(params, "require_above_vwap", true);
    let resonance_min_zt =
        param_i64(params, "resonance_min_zt", 2).map_err(crate::error::AppError::Other)?;
    let close_strength_min: Option<f64> =
        param_opt_f64(params, "close_strength_min", 0.0).map_err(crate::error::AppError::Other)?;
    // 源里 close_strength_min 默认 None（不启用），不是 0.0
    let close_strength_min: Option<f64> = match params.get("close_strength_min") {
        None | Some(Value::Null) => None,
        Some(_) => close_strength_min,
    };
    let top_n = param_i64(params, "top_n", 30).map_err(crate::error::AppError::Other)?;

    let all_dates = store::trading_dates(&state.db).await?;
    let dates: Vec<String> = all_dates
        .iter()
        .filter(|d| d.as_str() >= date_from && d.as_str() <= date_to)
        .cloned()
        .collect();
    if dates.is_empty() {
        return Ok(vec![]);
    }

    let mut lu_map: HashMap<String, Vec<RowMap>> = HashMap::new();
    let mut br_map: HashMap<String, Vec<RowMap>> = HashMap::new();
    let mut dn_map: HashMap<String, Vec<RowMap>> = HashMap::new();
    for dx in &all_dates {
        lu_map.insert(
            dx.clone(),
            store::get_pool(&state.db, "limit_up", dx, dx).await?,
        );
        br_map.insert(
            dx.clone(),
            store::get_pool(&state.db, "break", dx, dx).await?,
        );
        dn_map.insert(
            dx.clone(),
            store::get_pool(&state.db, "limit_down", dx, dx).await?,
        );
    }
    let all_idx: HashMap<String, usize> = all_dates
        .iter()
        .enumerate()
        .map(|(i, d)| (d.clone(), i))
        .collect();
    let lu_codes_d: HashMap<String, HashSet<String>> = lu_map
        .iter()
        .map(|(dx, rows)| {
            (
                dx.clone(),
                rows.iter()
                    .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
                    .collect(),
            )
        })
        .collect();

    // 每个交易日「行业 -> 非 ST 涨停家数」
    let mut ind_zt: HashMap<String, HashMap<String, i64>> = HashMap::new();
    for dx in &dates {
        let mut cnt: HashMap<String, i64> = HashMap::new();
        if let Some(rows) = lu_map.get(dx) {
            for x in rows {
                if is_st(x.get("name").and_then(Value::as_str)) {
                    continue;
                }
                let ind = row_str(x, "industry").unwrap_or_default();
                *cnt.entry(ind).or_insert(0) += 1;
            }
        }
        ind_zt.insert(dx.clone(), cnt);
    }

    // 候选 = 窗口内炸板池中的沪深主板/创业板非 ST 票（保持首次出现顺序）
    let mut cand_order: Vec<String> = Vec::new();
    let mut cand_by_code: HashMap<String, Vec<(String, RowMap)>> = HashMap::new();
    for dx in &dates {
        if let Some(rows) = br_map.get(dx) {
            for x in rows {
                let code = x.get("code").and_then(Value::as_str).unwrap_or("");
                if !is_tradable_board(code) || is_st(x.get("name").and_then(Value::as_str)) {
                    continue;
                }
                if !cand_by_code.contains_key(code) {
                    cand_order.push(code.to_string());
                }
                cand_by_code
                    .entry(code.to_string())
                    .or_default()
                    .push((dx.clone(), x.clone()));
            }
        }
    }
    if cand_by_code.is_empty() {
        return Ok(vec![]);
    }

    let mut codes: Vec<String> = cand_by_code.keys().cloned().collect();
    codes.sort();
    let win_start = crate::time::parse_ymd(&dates[0])
        .map(|d| crate::time::fmt_ymd(&(d - chrono::Duration::days(20))))
        .unwrap_or_else(|| dates[0].clone());
    let win_end = dates.last().cloned().unwrap_or_default();
    repo::ensure_code_klines(state, &codes, &win_start, &win_end).await;

    let kline_map = repo::get_kline_series_many(
        &state.db,
        &codes,
        &win_start,
        &win_end,
        &[
            "code", "date", "open", "high", "low", "close", "volume", "amount",
        ],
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

    let mut signals: Vec<RowMap> = Vec::new();
    for d in &dates {
        let env = super::market_env(state, d, &lu_map, &br_map, &dn_map, &all_dates).await;
        let day_ind = ind_zt.get(d).cloned().unwrap_or_default();

        for code in &cand_order {
            let Some(rows) = cand_by_code.get(code) else {
                continue;
            };
            let Some((_, row)) = rows.iter().find(|(dd, _)| dd == d) else {
                continue;
            };
            let kl = kline_map.get(code).map(|v| v.as_slice()).unwrap_or(&[]);
            let Some(pos) = pos_of.get(code) else {
                continue;
            };
            if kl.is_empty() {
                continue;
            }
            let Some(&di) = pos.get(d) else {
                continue;
            };
            if di < 5 {
                continue;
            }

            let kt = &kl[di];
            let close_opt = match row_f64(kt, "close") {
                Some(v) if v != 0.0 => Some(v),
                _ => row_f64(row, "price").filter(|v| *v != 0.0),
            };
            let Some(close) = close_opt else {
                continue;
            };
            let raw_close = row_f64(kt, "raw_close")
                .filter(|v| *v != 0.0)
                .unwrap_or(close);
            let prev_close = row_f64(&kl[di - 1], "close").unwrap_or(0.0);
            let mut pct = row_f64(row, "pct");
            if pct.is_none() && prev_close != 0.0 {
                pct = Some(py_round((close / prev_close - 1.0) * 100.0, 2));
            }
            let turnover = row_f64(row, "turnover");
            let amount = row_f64(row, "amount");
            let break_count = row.get("break_count").and_then(Value::as_i64);
            let first_seal = row_str(row, "first_seal");
            let sealsec = seal_time_seconds(first_seal.as_deref());
            let name = row.get("name").cloned().unwrap_or(Value::Null);

            let ma5: f64 =
                py_sum_f64((0..5).map(|j| row_f64(&kl[di - 4 + j], "close").unwrap_or(0.0))) / 5.0;
            let vols: Vec<f64> = (0..5)
                .map(|j| row_f64(&kl[di - 5 + j], "volume").unwrap_or(0.0))
                .collect();
            let avg5 = if vols.iter().all(|v| *v != 0.0) && vols.len() == 5 {
                py_sum_f64(vols.iter().copied()) / 5.0
            } else {
                0.0
            };
            let vr = if avg5 > 0.0 {
                Some(py_round(row_f64(kt, "volume").unwrap_or(0.0) / avg5, 2))
            } else {
                None
            };

            // VWAP = 成交额 / 成交量
            let kv = row_f64(kt, "volume").unwrap_or(0.0);
            let ka = row_f64(kt, "amount");
            let vwap: Option<f64> = match ka {
                Some(a) if kv > 0.0 && a != 0.0 => Some(a / kv),
                _ => None,
            };
            let above_vwap = match vwap {
                None => true,
                Some(v) => raw_close >= v,
            };

            let hi = row_f64(kt, "high");
            let lo = row_f64(kt, "low");
            let close_strength: Option<f64> = match (hi, lo) {
                (Some(h), Some(l)) if h > l => Some((close - l) / (h - l)),
                _ => None,
            };

            let industry = row_str(row, "industry");
            let peer_zt: Option<i64> = match industry.as_deref() {
                Some(ind) if !ind.is_empty() => Some(day_ind.get(ind).copied().unwrap_or(0)),
                _ => None,
            };

            let prev_b = prev_boards(code, d, &lu_codes_d, &all_idx, &all_dates);
            let attempt = prev_b + 1;

            let (rejected, flags) = negative_check(
                code,
                name.as_str(),
                false,
                break_count,
                Some(turnover.unwrap_or(0.0)),
                row_f64(row, "float_mv"),
                amount,
                Some(attempt),
                first_seal.as_deref(),
                true,
            );
            if rejected {
                continue;
            }
            let Some(amount) = amount else {
                continue;
            };
            if amount < min_amount {
                continue;
            }

            let mode: String;
            let confirm: String;
            let score_val: f64;
            let bc = break_count.unwrap_or(0);
            if attempt > board_max {
                mode = "高位炸板·回避".to_string();
                confirm = format!("冲高第 {attempt} 板时炸板，属高位接盘高危区，不参与");
                score_val = 40.0;
            } else if bc >= 3 {
                mode = "多次炸板·回避".to_string();
                confirm = format!(
                    "当日反复炸板 {} 次，分歧过大疑似出货",
                    break_count.unwrap_or(0)
                );
                score_val = 40.0;
            } else if turnover.map(|t| t > t_max).unwrap_or(false) {
                mode = "巨量分歧·回避".to_string();
                confirm = format!(
                    "炸板日换手 {}%，死亡换手(出货信号)",
                    py_float_str(turnover.unwrap_or(0.0))
                );
                score_val = 40.0;
            } else if turnover.map(|t| t < t_min).unwrap_or(false) {
                mode = "缩量炸板·回避".to_string();
                confirm = format!(
                    "炸板日换手仅 {}%，无量诱多、筹码断层",
                    py_float_str(turnover.unwrap_or(0.0))
                );
                score_val = 40.0;
            } else if pct.map(|p| p < pct_min).unwrap_or(false) {
                mode = "弱势炸板·回避".to_string();
                confirm = format!(
                    "炸板日收盘仅 {}%，承接不足(A 杀风险)",
                    py_float_str(pct.unwrap_or(0.0))
                );
                score_val = 40.0;
            } else if close < ma5 {
                mode = "破位炸板·回避".to_string();
                confirm = "炸板日收盘跌破 5 日线，生命线失守".to_string();
                score_val = 40.0;
            } else if require_above_vwap && !above_vwap {
                mode = "破均价线·回避".to_string();
                confirm = format!(
                    "收盘 {} 低于当日成交均价 {:.3}，尾盘买盘不占优、资金撤离",
                    py_float_str(raw_close),
                    vwap.unwrap_or(0.0)
                );
                score_val = 40.0;
            } else if close_strength_min.is_some()
                && close_strength.is_some()
                && close_strength.unwrap() < close_strength_min.unwrap()
            {
                let cs = close_strength.unwrap();
                let cmin = close_strength_min.unwrap();
                mode = "收盘弱势·回避".to_string();
                confirm = format!(
                    "收盘位于当日振幅 {} 位置(低于 {})，尾盘跳水",
                    py_percent0(cs),
                    py_percent0(cmin)
                );
                score_val = 40.0;
            } else if resonance_min_zt > 0
                && peer_zt.is_some()
                && peer_zt.unwrap() < resonance_min_zt
            {
                mode = "孤板无共振·回避".to_string();
                confirm = format!(
                    "所属板块「{}」当日涨停仅 {} 家，题材未发酵、孤板易终结",
                    industry.as_deref().unwrap_or(""),
                    peer_zt.unwrap_or(0)
                );
                score_val = 40.0;
            } else if sealsec.map(|s| s >= late_seal).unwrap_or(false) {
                mode = "尾盘炸板·回避".to_string();
                confirm = "尾盘才触板，封板成本低、次日溢价低".to_string();
                score_val = 40.0;
            } else if sealsec.map(|s| s > early_seal).unwrap_or(false) {
                mode = "非早板炸板·回避".to_string();
                confirm = "封板时间偏晚(非 10:30 前硬板)，低吸确定性不足".to_string();
                score_val = 40.0;
            } else if env == "退潮" {
                mode = "退潮炸板·回避".to_string();
                confirm = "退潮/冰点期炸板反包成功率低，不做逆势低吸".to_string();
                score_val = 40.0;
            } else {
                // 可买入：缩量洗盘型炸板，次日低吸
                let mut sc = 55.0_f64;
                if let Some(ss) = sealsec {
                    if ss <= VERY_EARLY_SEAL_SEC {
                        sc += 12.0;
                    } else if ss <= EARLY_SEAL_SEC {
                        sc += 8.0;
                    } else {
                        sc += 4.0;
                    }
                }
                sc += if attempt == 1 { 12.0 } else { 6.0 };
                if bc <= 1 {
                    sc += 10.0;
                }
                if let Some(t) = turnover {
                    if (5.0..=15.0).contains(&t) {
                        sc += 8.0;
                    }
                }
                if let Some(p) = pct {
                    if p >= 7.0 {
                        sc += 8.0;
                    } else if p >= 5.0 {
                        sc += 4.0;
                    }
                }
                if let Some(v) = vr {
                    if v <= 1.5 {
                        sc += 6.0;
                    }
                }
                if env == "主升" {
                    sc += 6.0;
                } else if env == "发酵" {
                    sc += 3.0;
                }
                let sc = py_round(sc.min(100.0), 1);
                let prefix = if attempt == 1 {
                    "首板"
                } else if attempt == 2 {
                    "二板"
                } else {
                    "连板"
                };
                mode = format!("{prefix}·炸板低吸");
                confirm = "次日竞价平开~小幅低开(-7%~+3%)缩量企稳处低吸；高开>3%不追，跌破炸板日最低价止损。".to_string();
                score_val = sc;
            }

            let meta_json = pack_meta(&[
                (
                    "flags",
                    Value::Array(flags.iter().map(|x| Value::from(x.as_str())).collect()),
                ),
                ("confirm", Value::from(confirm)),
                ("prev_boards", Value::from(prev_b)),
                ("attempt", Value::from(attempt)),
                (
                    "break_count",
                    break_count.map(Value::from).unwrap_or(Value::Null),
                ),
                ("pct", pct.map(Value::from).unwrap_or(Value::Null)),
                ("turnover", turnover.map(Value::from).unwrap_or(Value::Null)),
                ("vol_ratio", vr.map(Value::from).unwrap_or(Value::Null)),
                (
                    "seal_time",
                    first_seal
                        .as_ref()
                        .map(|s| Value::from(s.clone()))
                        .unwrap_or(Value::Null),
                ),
                ("amount", Value::from(amount)),
                ("ma5", Value::from(py_round(ma5, 3))),
                (
                    "vwap",
                    vwap.map(|v| Value::from(py_round(v, 3)))
                        .unwrap_or(Value::Null),
                ),
                ("above_vwap", Value::from(above_vwap)),
                (
                    "close_strength",
                    close_strength
                        .map(|v| Value::from(py_round(v, 3)))
                        .unwrap_or(Value::Null),
                ),
                (
                    "industry",
                    industry
                        .as_ref()
                        .map(|s| Value::from(s.clone()))
                        .unwrap_or(Value::Null),
                ),
                ("peer_zt", peer_zt.map(Value::from).unwrap_or(Value::Null)),
                ("env", Value::from(env)),
            ]);

            let mut m = Map::new();
            m.insert("date".into(), Value::from(d.as_str()));
            m.insert("code".into(), Value::from(code.as_str()));
            m.insert("name".into(), name);
            m.insert("strategy".into(), Value::from(STRATEGY));
            m.insert("mode".into(), Value::from(mode));
            m.insert("price".into(), Value::from(raw_close));
            m.insert("score".into(), Value::from(score_val));
            m.insert("meta_json".into(), Value::from(meta_json));
            signals.push(m);
        }
    }

    Ok(super::dedup_top_n(signals, top_n, dates.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_formatting_matches_python() {
        assert_eq!(py_percent0(0.25), "25%");
        assert_eq!(py_percent0(0.0), "0%");
        assert_eq!(py_percent0(1.0), "100%");
    }

    #[test]
    fn prev_boards_counts_consecutive_limit_up_before_d() {
        let all_dates = vec![
            "20260105".to_string(),
            "20260106".to_string(),
            "20260107".to_string(),
            "20260108".to_string(),
        ];
        let all_idx: HashMap<String, usize> = all_dates
            .iter()
            .enumerate()
            .map(|(i, d)| (d.clone(), i))
            .collect();
        let mut lu: HashMap<String, HashSet<String>> = HashMap::new();
        lu.insert(
            "20260105".into(),
            ["600000".to_string()].into_iter().collect(),
        );
        lu.insert(
            "20260106".into(),
            ["600000".to_string()].into_iter().collect(),
        );
        lu.insert(
            "20260107".into(),
            ["600001".to_string()].into_iter().collect(),
        );
        assert_eq!(
            prev_boards("600000", "20260106", &lu, &all_idx, &all_dates),
            1
        );
        assert_eq!(
            prev_boards("600000", "20260107", &lu, &all_idx, &all_dates),
            2
        );
        assert_eq!(
            prev_boards("600000", "20260108", &lu, &all_idx, &all_dates),
            0
        );
        assert_eq!(
            prev_boards("600000", "20990101", &lu, &all_idx, &all_dates),
            0
        );
    }
}
