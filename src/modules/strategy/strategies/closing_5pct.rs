//! closing-5pct 四模型信号引擎（对齐 `app/strategy/closing_5pct.py`）。
use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use crate::modules::strategy::factors::{
    limit_pct, pack_meta, param_f64, param_i64, py_round, row_f64, row_str, seal_time_seconds,
};
use crate::modules::strategy::negative_list::negative_check;

const STRATEGY: &str = "closing-5pct";

fn board(code: &str) -> &'static str {
    if code.starts_with("600")
        || code.starts_with("601")
        || code.starts_with("603")
        || code.starts_with("605")
    {
        "沪主板"
    } else if code.starts_with("000")
        || code.starts_with("001")
        || code.starts_with("002")
        || code.starts_with("003")
    {
        "深主板"
    } else if code.starts_with("300") || code.starts_with("301") {
        "创业板"
    } else {
        "科创板(仅参考)"
    }
}

fn board_allow(code: &str) -> bool {
    [
        "600", "601", "603", "605", "000", "001", "002", "003", "300", "301",
    ]
    .iter()
    .any(|p| code.starts_with(p))
}

/// Python `x.get("pct") or 0` 的 JSON 数值（falsy 时为 int 0）。
fn or_zero(orig: Option<f64>) -> Value {
    match orig {
        Some(v) if v != 0.0 => Value::from(v),
        _ => Value::from(0i64),
    }
}

pub async fn run(
    state: &AppState,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    let min_amount =
        param_f64(params, "min_amount", 200_000_000.0).map_err(crate::error::AppError::Other)?;
    let top_n = param_i64(params, "top_n", 40).map_err(crate::error::AppError::Other)?;
    let pct_th = param_f64(params, "pct_th", 5.0).map_err(crate::error::AppError::Other)?;

    let all_dates = store::trading_dates(&state.db).await?;
    let dates: Vec<String> = all_dates
        .into_iter()
        .filter(|d| d.as_str() >= date_from && d.as_str() <= date_to)
        .collect();
    if dates.is_empty() {
        return Ok(vec![]);
    }

    let mut limit_up: HashMap<String, Vec<RowMap>> = HashMap::new();
    let mut breaks: HashMap<String, Vec<RowMap>> = HashMap::new();
    let mut snaps: HashMap<String, Vec<RowMap>> = HashMap::new();
    for d in &dates {
        limit_up.insert(
            d.clone(),
            store::get_pool(&state.db, "limit_up", d, d).await?,
        );
        breaks.insert(d.clone(), store::get_pool(&state.db, "break", d, d).await?);
        snaps.insert(d.clone(), store::get_snapshot(&state.db, d).await?);
    }

    let mut signals: Vec<RowMap> = Vec::new();
    for d in &dates {
        let lu: &[RowMap] = limit_up.get(d).map(|v| v.as_slice()).unwrap_or(&[]);
        let br: &[RowMap] = breaks.get(d).map(|v| v.as_slice()).unwrap_or(&[]);
        let sn: &[RowMap] = snaps.get(d).map(|v| v.as_slice()).unwrap_or(&[]);

        // cand: 有序（lu → br → snap）
        let mut cand_order: Vec<String> = Vec::new();
        let mut cand: HashMap<String, (&RowMap, &'static str)> = HashMap::new();
        for x in lu {
            let code = x
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !code.is_empty() {
                if !cand.contains_key(&code) {
                    cand_order.push(code.clone());
                }
                cand.insert(code, (x, "zt"));
            }
        }
        for x in br {
            let code = x
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !code.is_empty()
                && !cand.contains_key(&code)
                && row_f64(x, "pct").unwrap_or(0.0) >= pct_th
            {
                cand_order.push(code.clone());
                cand.insert(code, (x, "break"));
            }
        }
        for x in sn {
            let code = x.get("code").and_then(Value::as_str).unwrap_or("");
            if code.is_empty() || cand.contains_key(code) {
                continue;
            }
            let lim = limit_pct(code, x.get("name").and_then(Value::as_str).unwrap_or(""));
            if lim < 10.0 {
                continue;
            }
            let pct = row_f64(x, "pct").unwrap_or(0.0);
            if pct >= pct_th && pct < lim - 0.5 {
                cand_order.push(code.to_string());
                cand.insert(code.to_string(), (x, "spot"));
            }
        }

        let mut amt_sorted: Vec<f64> = cand
            .values()
            .map(|(x, _)| row_f64(x, "amount").unwrap_or(0.0))
            .collect();
        amt_sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        for code in &cand_order {
            let Some((x, src)) = cand.get(code) else {
                continue;
            };
            let is_zt = *src == "zt";
            let name = x.get("name").cloned().unwrap_or(Value::Null);
            let pct_raw = row_f64(x, "pct");
            let pct = pct_raw.unwrap_or(0.0);
            let amount = row_f64(x, "amount");
            let turnover_raw = row_f64(x, "turnover");
            let turnover = turnover_raw.unwrap_or(0.0);
            let float_mv = row_f64(x, "float_mv");
            let break_count = x.get("break_count").and_then(Value::as_i64);
            let consecutive = x.get("consecutive").and_then(Value::as_i64);
            let amplitude = row_f64(x, "amplitude");
            let price = x.get("price").cloned().unwrap_or(Value::Null);
            let first_seal = row_str(x, "first_seal");

            // 板块范围限定：只放行主板/创业板
            if !board_allow(code) {
                continue;
            }
            if pct < pct_th {
                continue;
            }

            let (rejected, flags) = negative_check(
                code,
                name.as_str(),
                is_zt,
                break_count,
                Some(turnover),
                float_mv,
                amount,
                consecutive,
                first_seal.as_deref(),
                !is_zt,
            );
            if rejected {
                continue;
            }
            if amount.is_none() || amount.unwrap_or(0.0) < min_amount {
                continue;
            }

            let mut tick: Option<(&'static str, &'static str)> = None;
            let mut score = 0.0_f64;

            // 模型4: 多头力竭/诱多出货
            if !is_zt {
                if let Some(a) = amplitude {
                    if a >= 10.0 {
                        score = 20.0;
                        tick = Some(("诱多出货(回避)", "次日大概率低开，套牢盘竞压"));
                    }
                }
                if tick.is_none()
                    && amount.unwrap_or(0.0) >= 1.5e9
                    && amplitude.unwrap_or(0.0) >= 6.0
                {
                    score = 15.0;
                    tick = Some(("诱多出货(回避)", "高位炸板巨量，回避"));
                }
            }

            // 新模型: 大阳未封
            if tick.is_none() && !is_zt {
                if turnover >= 15.0 && amount.unwrap_or(0.0) >= 500_000_000.0 {
                    score = score.max(66.0);
                    tick = Some((
                        "大阳强洗(未封板)",
                        "次日竞价高开承接则参与；低开/破分时放弃",
                    ));
                } else if turnover >= 8.0 && amount.unwrap_or(0.0) >= 300_000_000.0 {
                    score = score.max(60.0);
                    tick = Some(("大阳强洗(未封板)", "次日竞价高开承接则参与；低开破位放弃"));
                } else if amount.unwrap_or(0.0) >= 200_000_000.0 {
                    score = score.max(50.0);
                    tick = Some(("大阳未封(观察)", "次日需放量承接确认"));
                }
            }

            // 模型1: 巨量分歧/烂板弱转强
            if tick.is_none() && is_zt {
                let bc = break_count.unwrap_or(0);
                if bc != 0 && bc >= 2 && turnover >= 8.0 {
                    score = score.max(68.0);
                    tick = Some(("烂板弱转强", "次日竞价大幅高开/抢筹则买；平开低走判死刑"));
                } else if bc != 0 && bc == 1 && turnover >= 15.0 {
                    score = score.max(60.0);
                    tick = Some(("烂板弱转强(单次炸板)", "次日竞价验证"));
                }
            }

            // 模型2: 高辨识度流动性聚光
            if tick.is_none() && is_zt {
                let amt_rank = amt_sorted
                    .iter()
                    .filter(|a| **a > amount.unwrap_or(0.0))
                    .count() as i64
                    + 1;
                if amount.unwrap_or(0.0) >= 1.5e9 || amt_rank <= 3 {
                    score = score.max(74.0);
                    tick = Some(("高辨识度流动性聚光", "次日聚光灯延续,买盘充足"));
                } else if turnover >= 10.0 && amount.unwrap_or(0.0) >= 800_000_000.0 {
                    score = score.max(62.0);
                    tick = Some(("高辨识度(充分换手)", "次日承接确认"));
                }
            }

            // 模型3: 主升缩量/温和加速
            if tick.is_none() && is_zt {
                let consec = consecutive.unwrap_or(0);
                let seal = seal_time_seconds(first_seal.as_deref());
                if consec >= 2 && turnover < 15.0 && seal.map(|s| s < 1800).unwrap_or(false) {
                    score = score.max(70.0);
                    tick = Some(("主升温和加速", "次日分时站稳均线上方"));
                } else if consec == 1 && turnover < 8.0 && seal.map(|s| s < 1200).unwrap_or(false) {
                    score = score.max(55.0);
                    tick = Some(("一字/缩量首板", "次日需放量承接确认"));
                }
            }

            // 兜底：普通涨停
            if tick.is_none() && is_zt && amount.unwrap_or(0.0) >= 600_000_000.0 {
                score = score.max(45.0);
                tick = Some(("普通涨停(观察)", "次日竞价走强才考虑"));
            }

            if let Some((mode, confirm)) = tick {
                let score = py_round(score.clamp(0.0, 100.0), 1);
                let turnover_meta: Value = if turnover_raw.unwrap_or(0.0) != 0.0 {
                    Value::from(py_round(turnover, 2))
                } else {
                    Value::from(0i64)
                };
                let consecutive_val = consecutive.map(Value::from).unwrap_or(Value::Null);
                let break_val = break_count.map(Value::from).unwrap_or(Value::Null);
                let meta_json = pack_meta(&[
                    (
                        "flags",
                        Value::Array(flags.iter().map(|x| Value::from(x.as_str())).collect()),
                    ),
                    ("board", Value::from(board(code))),
                    ("src", Value::from(*src)),
                    ("confirm", Value::from(confirm)),
                    ("pct", or_zero(pct_raw)),
                    ("consecutive", consecutive_val),
                    ("break_count", break_val),
                    ("turnover", turnover_meta),
                    ("amount", amount.map(Value::from).unwrap_or(Value::Null)),
                    (
                        "amplitude",
                        amplitude.map(Value::from).unwrap_or(Value::Null),
                    ),
                ]);

                let mut m = Map::new();
                m.insert("date".into(), Value::from(d.as_str()));
                m.insert("code".into(), Value::from(code.as_str()));
                m.insert("name".into(), name);
                m.insert("strategy".into(), Value::from(STRATEGY));
                m.insert("mode".into(), Value::from(mode));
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
    fn board_and_allow_rules() {
        assert_eq!(board("600000"), "沪主板");
        assert_eq!(board("000001"), "深主板");
        assert_eq!(board("300750"), "创业板");
        assert_eq!(board("688001"), "科创板(仅参考)");
        assert!(board_allow("605001"));
        assert!(board_allow("301001"));
        assert!(!board_allow("688001"));
        assert!(!board_allow("920001"));
    }

    #[test]
    fn or_zero_preserves_python_int_zero() {
        assert_eq!(or_zero(None), Value::from(0i64));
        assert_eq!(or_zero(Some(0.0)), Value::from(0i64));
        assert_eq!(or_zero(Some(5.5)), Value::from(5.5));
    }

    #[test]
    fn strategy_id_matches_source() {
        assert_eq!(STRATEGY, "closing-5pct");
    }
}
