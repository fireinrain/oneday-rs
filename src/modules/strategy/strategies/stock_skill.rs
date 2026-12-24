//! stock-skill 四形态信号引擎（对齐 `app/strategy/stock_skill.py`）。
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use crate::modules::strategy::factors::{
    is_a_share, next_business_day, pack_meta, param_f64, param_i64, py_round, row_f64, row_str,
    seal_time_seconds,
};
use crate::modules::strategy::negative_list::negative_check;

const STRATEGY: &str = "stock-skill";

/// 取最高分形态；同分保持先出现者（对齐 Python `max(modes, key=...)`）。
fn best_mode(
    modes: &[(f64, &'static str, &'static str)],
) -> Option<(f64, &'static str, &'static str)> {
    let mut best: Option<(f64, &'static str, &'static str)> = None;
    for m in modes {
        match best {
            None => best = Some(*m),
            Some(b) if m.0 > b.0 => best = Some(*m),
            _ => {}
        }
    }
    best
}

pub async fn run(
    state: &AppState,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    let min_amount =
        param_f64(params, "min_amount", 300_000_000.0).map_err(crate::error::AppError::Other)?;
    let weak_turnover =
        param_f64(params, "weak_turnover", 10.0).map_err(crate::error::AppError::Other)?;
    let weak_break = param_i64(params, "weak_break", 1).map_err(crate::error::AppError::Other)?;
    let leader_amt_rank =
        param_i64(params, "leader_amt_rank", 5).map_err(crate::error::AppError::Other)?;
    let top_n = param_i64(params, "top_n", 30).map_err(crate::error::AppError::Other)?;

    let all_dates = store::trading_dates(&state.db).await?;
    let dates: Vec<String> = all_dates
        .into_iter()
        .filter(|d| d.as_str() >= date_from && d.as_str() <= date_to)
        .collect();
    if dates.len() < 2 {
        return Ok(vec![]);
    }

    let mut limit_up: HashMap<String, Vec<RowMap>> = HashMap::new();
    let mut breaks: HashMap<String, Vec<RowMap>> = HashMap::new();
    let mut down: HashMap<String, Vec<RowMap>> = HashMap::new();
    for d in &dates {
        limit_up.insert(
            d.clone(),
            store::get_pool(&state.db, "limit_up", d, d).await?,
        );
        breaks.insert(d.clone(), store::get_pool(&state.db, "break", d, d).await?);
        down.insert(
            d.clone(),
            store::get_pool(&state.db, "limit_down", d, d).await?,
        );
    }

    let mut signals: Vec<RowMap> = Vec::new();
    for (i, d) in dates.iter().enumerate() {
        let lu: &[RowMap] = limit_up.get(d).map(|v| v.as_slice()).unwrap_or(&[]);
        let br: &[RowMap] = breaks.get(d).map(|v| v.as_slice()).unwrap_or(&[]);
        let dt: &[RowMap] = down.get(d).map(|v| v.as_slice()).unwrap_or(&[]);

        let env_bad = dt.len() >= 10 || lu.len() < 20;
        let _nxt = next_business_day(&dates, d);
        let prev_d = if i > 0 {
            Some(dates[i - 1].as_str())
        } else {
            None
        };
        let prev_lu: &[RowMap] = prev_d
            .and_then(|pd| limit_up.get(pd))
            .map(|v| v.as_slice())
            .unwrap_or(&[]);

        // 候选 = 涨停池（沪深 A 股）∪ 炸板池（沪深 A 股、去重）
        let mut cand: Vec<&RowMap> = Vec::new();
        let mut cand_codes: HashSet<String> = HashSet::new();
        for x in lu {
            let code = x.get("code").and_then(Value::as_str).unwrap_or("");
            if is_a_share(code) {
                cand_codes.insert(code.to_string());
                cand.push(x);
            }
        }
        for x in br {
            let code = x.get("code").and_then(Value::as_str).unwrap_or("");
            if is_a_share(code) && !cand_codes.contains(code) {
                cand_codes.insert(code.to_string());
                cand.push(x);
            }
        }

        let lu_codes: HashSet<String> = lu
            .iter()
            .filter_map(|x| x.get("code").and_then(Value::as_str).map(str::to_string))
            .collect();
        let br_codes: HashSet<String> = br
            .iter()
            .filter_map(|x| x.get("code").and_then(Value::as_str).map(str::to_string))
            .collect();

        // 第一遍：负面清单一票否决 + 流动性门槛
        let mut kept: Vec<(&RowMap, Vec<String>)> = Vec::new();
        for x in cand {
            let code = x.get("code").and_then(Value::as_str).unwrap_or("");
            let amount = row_f64(x, "amount");
            let name = row_str(x, "name");
            let is_zt = lu_codes.contains(code);
            let (rejected, flags) = negative_check(
                code,
                name.as_deref(),
                is_zt,
                x.get("break_count").and_then(Value::as_i64),
                row_f64(x, "turnover"),
                row_f64(x, "float_mv"),
                amount,
                x.get("consecutive").and_then(Value::as_i64),
                x.get("first_seal").and_then(Value::as_str),
                !is_zt,
            );
            if rejected || amount.is_none() || amount.unwrap_or(0.0) < min_amount {
                continue;
            }
            kept.push((x, flags.into_iter().collect()));
        }

        let mut amt_sorted: Vec<f64> = kept
            .iter()
            .map(|(x, _)| row_f64(x, "amount").unwrap_or(0.0))
            .collect();
        amt_sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        // 第二遍：形态判定（互斥，优先级：弱转强 > 卡位 > 逆市 > 辨识度）
        for (x, flag_list) in kept {
            let code = x.get("code").and_then(Value::as_str).unwrap_or("");
            let name = x.get("name").cloned().unwrap_or(Value::Null);
            let is_zt = lu_codes.contains(code);
            let amount = row_f64(x, "amount");
            let turnover = row_f64(x, "turnover").unwrap_or(0.0);
            let first_seal = row_str(x, "first_seal");
            let break_count = x.get("break_count").and_then(Value::as_i64);
            let consecutive = x.get("consecutive").and_then(Value::as_i64);
            let pct = x.get("pct").cloned().unwrap_or(Value::Null);
            let price = x.get("price").cloned().unwrap_or(Value::Null);
            let seal_time = seal_time_seconds(first_seal.as_deref());

            let mut modes: Vec<(f64, &'static str, &'static str)> = Vec::new();
            let bc = break_count.unwrap_or(0);
            let bc_truthy = bc != 0;

            // 形态1: 弱转强
            if !is_zt {
                if bc_truthy && bc >= weak_break && turnover >= weak_turnover {
                    modes.push((
                        (55 + bc * 8).min(100) as f64,
                        "弱转强(等待次日竞价)",
                        "次日竞价高开>=3% 或 放量拉板",
                    ));
                }
            } else if is_zt && bc_truthy && bc >= weak_break && turnover >= weak_turnover {
                modes.push((
                    (60 + bc * 8).min(100) as f64,
                    "弱转强(烂板涨停)",
                    "次日竞价高开>=3% 则确认；低开走弱即放弃",
                ));
            }

            // 形态2: 新龙头卡位
            if is_zt {
                let prev_high = if prev_lu.is_empty() {
                    0
                } else {
                    prev_lu
                        .iter()
                        .map(|y| y.get("consecutive").and_then(Value::as_i64).unwrap_or(0))
                        .max()
                        .unwrap_or(0)
                };
                let mut old_broken = false;
                if !prev_lu.is_empty() {
                    for tp in prev_lu {
                        let tcode = tp.get("code").and_then(Value::as_str).unwrap_or("");
                        let tconsec = tp.get("consecutive").and_then(Value::as_i64).unwrap_or(0);
                        if tconsec >= prev_high
                            && !lu_codes.contains(tcode)
                            && br_codes.contains(tcode)
                        {
                            old_broken = true;
                            break;
                        }
                    }
                }
                if prev_high >= 3 && old_broken && seal_time.map(|s| s < 1800).unwrap_or(false) {
                    modes.push((72.0, "新龙头卡位", "板块效应扩散,封单坚决则确认"));
                }
            }

            // 形态3: 逆市加速
            if is_zt && env_bad {
                if seal_time.map(|s| s < 900).unwrap_or(false) {
                    modes.push((78.0, "逆市加速", "大盘环境差背景下一字/秒板"));
                } else if first_seal
                    .as_deref()
                    .map(|fs| !fs.is_empty() && fs.starts_with("09"))
                    .unwrap_or(false)
                {
                    modes.push((65.0, "逆市加速(早盘封板)", "连续竞价确认承接"));
                }
            }

            // 形态4: 高辨识度核心(佛山逻辑)
            if let Some(amount) = amount {
                if is_zt {
                    let amt_rank = amt_sorted.iter().filter(|a| **a > amount).count() as i64 + 1;
                    if amt_rank <= leader_amt_rank {
                        modes.push((74.0, "高辨识度核心", "次日放量承接则持有兑现流动性"));
                    } else if amount >= 1.5e9 {
                        modes.push((66.0, "高辨识度核心(大额成交)", "次日不破承接位"));
                    }
                }
            }

            if let Some(best) = best_mode(&modes) {
                let score = py_round(best.0.min(100.0), 1);
                let turnover_meta: Value = if turnover != 0.0 {
                    Value::from(py_round(turnover, 2))
                } else {
                    Value::Null
                };
                let max_consec: Value = consecutive.map(Value::from).unwrap_or(Value::Null);
                let max_break: Value = break_count.map(Value::from).unwrap_or(Value::Null);
                let meta_json = pack_meta(&[
                    (
                        "flags",
                        Value::Array(flag_list.iter().map(|x| Value::from(x.as_str())).collect()),
                    ),
                    ("confirm", Value::from(best.2)),
                    ("consecutive", max_consec),
                    ("break_count", max_break),
                    ("turnover", turnover_meta),
                    ("pct", pct),
                    ("amount", Value::from(amount.unwrap_or(0.0))),
                    ("env_bad", Value::from(env_bad)),
                ]);

                let mut m = Map::new();
                m.insert("date".into(), Value::from(d.as_str()));
                m.insert("code".into(), Value::from(code));
                m.insert("name".into(), name);
                m.insert("strategy".into(), Value::from(STRATEGY));
                m.insert("mode".into(), Value::from(best.1));
                m.insert("price".into(), price);
                m.insert("score".into(), Value::from(score));
                m.insert("meta_json".into(), Value::from(meta_json));
                signals.push(m);
            }
        }
    }

    Ok(super::dedup_top_n(signals, top_n, dates.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_mode_picks_highest_and_keeps_first_on_tie() {
        let modes = vec![
            (72.0, "新龙头卡位", "confirm"),
            (78.0, "逆市加速", "confirm2"),
            (78.0, "逆市加速2", "confirm3"),
        ];
        let b = best_mode(&modes).unwrap();
        assert_eq!(b.1, "逆市加速");
        assert_eq!(best_mode(&[]), None);
    }

    #[test]
    fn strategy_id_matches_source() {
        assert_eq!(STRATEGY, "stock-skill");
    }
}
