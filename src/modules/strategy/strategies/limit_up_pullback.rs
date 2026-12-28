//! limit-up-pullback 涨停缩量回调信号引擎（对齐 `app/strategy/limit_up_pullback.py`）。
use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use crate::modules::strategy::factors::{
    is_tradable_board, pack_meta, param_bool, param_f64, param_i64, py_float_str, py_round,
    py_sum_f64, row_f64, seal_time_seconds,
};
use crate::modules::strategy::negative_list::negative_check;
use crate::modules::strategy::repo;

const STRATEGY: &str = "limit-up-pullback";

/// 可买入信号的 mode：首板/二板/连板 + `·缩量回调` + 可选 `·企稳`。
fn buy_mode(consecutive: i64, lower_shadow: f64, doji: f64) -> String {
    let staple = if lower_shadow >= 0.3 || doji <= 0.25 {
        "·企稳"
    } else {
        ""
    };
    let prefix = if consecutive == 1 {
        "首板"
    } else if consecutive == 2 {
        "二板"
    } else {
        "连板"
    };
    format!("{prefix}·缩量回调{staple}")
}

pub async fn run(
    state: &AppState,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    let max_gap = param_i64(params, "max_gap", 4).map_err(crate::error::AppError::Other)?;
    let pull_min = param_f64(params, "pull_min", -12.0).map_err(crate::error::AppError::Other)?;
    let vol_max = param_f64(params, "vol_max", 0.65).map_err(crate::error::AppError::Other)?;
    let avg_vol_max =
        param_f64(params, "avg_vol_max", 0.85).map_err(crate::error::AppError::Other)?;
    let min_amount =
        param_f64(params, "min_amount", 200_000_000.0).map_err(crate::error::AppError::Other)?;
    let board_max = param_i64(params, "board_max", 2).map_err(crate::error::AppError::Other)?;
    let require_staple = param_bool(params, "require_staple", true);
    let allow_choppy = param_bool(params, "allow_choppy", false);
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

    // code -> [(up_date, row)]，保持首次出现顺序
    let mut up_order: Vec<String> = Vec::new();
    let mut up_by_code: HashMap<String, Vec<(String, RowMap)>> = HashMap::new();
    for dx in &all_dates {
        if let Some(rows) = lu_map.get(dx) {
            for x in rows {
                let code = x.get("code").and_then(Value::as_str).unwrap_or("");
                if !is_tradable_board(code) {
                    continue;
                }
                if !up_by_code.contains_key(code) {
                    up_order.push(code.to_string());
                }
                up_by_code
                    .entry(code.to_string())
                    .or_default()
                    .push((dx.clone(), x.clone()));
            }
        }
    }

    let dates0_pos = all_dates.iter().position(|x| x == &dates[0]).unwrap_or(0) as i64;
    let mut codes: Vec<String> = Vec::new();
    for code in &up_order {
        if let Some(ups) = up_by_code.get(code) {
            if let Some((last_d, _)) = ups.last() {
                if let Some(pos) = all_dates.iter().position(|x| x == last_d) {
                    if pos as i64 >= dates0_pos - max_gap - 1 {
                        codes.push(code.clone());
                    }
                }
            }
        }
    }

    let win_start_d = crate::time::parse_ymd(all_dates.first().map(|s| s.as_str()).unwrap_or(""))
        .map(|d| crate::time::fmt_ymd(&(d - chrono::Duration::days(20))))
        .unwrap_or_else(|| all_dates.first().cloned().unwrap_or_default());
    let win_end_d = all_dates.last().cloned().unwrap_or_default();
    repo::ensure_code_klines(state, &codes, &win_start_d, &win_end_d).await;

    let kline_map = repo::get_kline_series_many(
        &state.db,
        &codes,
        &win_start_d,
        &win_end_d,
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

    let lu_codes_d: HashMap<String, std::collections::HashSet<String>> = lu_map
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

    let mut signals: Vec<RowMap> = Vec::new();
    for d in &dates {
        let env = super::market_env(state, d, &lu_map, &br_map, &dn_map, &all_dates).await;
        let today_lu = lu_codes_d.get(d).cloned().unwrap_or_default();

        for code in &up_order {
            if today_lu.contains(code) {
                continue;
            }
            let Some(ups) = up_by_code.get(code) else {
                continue;
            };
            let up_days: Vec<&(String, RowMap)> = ups
                .iter()
                .filter(|(du, _)| du.as_str() < d.as_str())
                .collect();
            let Some((ref_d, ref_row)) = up_days.last().map(|x| (&x.0, &x.1)) else {
                continue;
            };
            let Some(kl) = kline_map.get(code) else {
                continue;
            };
            if kl.is_empty() {
                continue;
            }
            let Some(pos) = pos_of.get(code) else {
                continue;
            };
            let gi = pos.get(ref_d).map(|v| *v as i64).unwrap_or(-1);
            let di = pos.get(d).map(|v| *v as i64).unwrap_or(-1);
            if gi < 0 || di < 0 {
                continue;
            }
            let gap_days = di - gi;
            if gap_days <= 0 || gap_days > max_gap {
                continue;
            }
            let giu = gi as usize;
            let diu = di as usize;
            let kr = &kl[giu];
            let kt = &kl[diu];
            let ref_vol = row_f64(kr, "volume").unwrap_or(0.0);
            if ref_vol <= 0.0 {
                continue;
            }
            let kr_close = row_f64(kr, "close").unwrap_or(0.0);
            let kt_close = row_f64(kt, "close").unwrap_or(0.0);
            let pull_chg = py_round((kt_close / kr_close - 1.0) * 100.0, 2);
            if pull_chg >= -0.5 {
                continue;
            }
            let seg: &[RowMap] = &kl[giu + 1..=diu];
            let ratios: Vec<f64> = seg
                .iter()
                .map(|r| row_f64(r, "volume").unwrap_or(0.0) / ref_vol)
                .collect();
            let Some(&vol_ratio) = ratios.last() else {
                continue;
            };
            let avg_ratio = py_round(py_sum_f64(ratios.iter().copied()) / ratios.len() as f64, 3);
            let up_chg = if diu > 0 {
                let prev_close = row_f64(&kl[diu - 1], "close").unwrap_or(0.0);
                py_round((kt_close / prev_close - 1.0) * 100.0, 2)
            } else {
                0.0
            };
            let rng = row_f64(kt, "high").unwrap_or(0.0) - row_f64(kt, "low").unwrap_or(0.0);
            let kt_low = row_f64(kt, "low").unwrap_or(0.0);
            let kt_open = row_f64(kt, "open").unwrap_or(kt_close);
            let lower_shadow = if rng > 0.0 {
                (kt_open.min(kt_close) - kt_low) / rng
            } else {
                0.0
            };
            let doji = if rng > 0.0 {
                (kt_close - kt_open).abs() / rng
            } else {
                1.0
            };
            let broken = kt_low < row_f64(kr, "low").unwrap_or(0.0);
            let deep = pull_chg <= pull_min;

            let name = ref_row.get("name").cloned().unwrap_or(Value::Null);
            let consecutive = match ref_row.get("consecutive").and_then(Value::as_i64) {
                Some(v) if v != 0 => v,
                _ => 1,
            };
            let Some(ref_amount) = row_f64(ref_row, "amount") else {
                continue;
            };
            if ref_amount < min_amount {
                continue;
            }
            let turn = row_f64(ref_row, "turnover");

            let (rejected, flags) = negative_check(
                code,
                name.as_str(),
                false,
                None,
                Some(turn.unwrap_or(0.0)),
                None,
                Some(ref_amount),
                Some(consecutive),
                ref_row.get("first_seal").and_then(Value::as_str),
                false,
            );
            if rejected {
                continue;
            }

            let env_bad = env == "退潮";
            let mode: &str;
            let confirm: String;
            let score_val: f64;
            if consecutive > board_max {
                mode = "高位连板·回调(回避)";
                confirm = "连板>=3 回调属接盘高危区，不参与".to_string();
                score_val = 40.0;
            } else if broken {
                mode = "破位回调·缩量失效(回避)";
                confirm = "收盘跌破涨停日最低价，洗盘失败".to_string();
                score_val = 40.0;
            } else if vol_ratio >= 1.0 {
                mode = "放量回调·出货信号(回避)";
                confirm = "回调放量(≥涨停日量)，疑似出货".to_string();
                score_val = 40.0;
            } else if deep {
                mode = "深调破势·回调过深(回避)";
                confirm = format!("回调幅度 {}% 超出允许下限", py_float_str(pull_chg));
                score_val = 40.0;
            } else if !env_bad
                && (allow_choppy || env == "主升" || env == "发酵")
                && vol_ratio <= vol_max
                && avg_ratio <= avg_vol_max
            {
                let staple_ok = up_chg >= -0.5 || lower_shadow >= 0.3 || doji <= 0.25;
                if require_staple && !staple_ok {
                    continue;
                }
                let mut sc = 50.0_f64;
                sc += if consecutive == 1 {
                    15.0
                } else if consecutive == 2 {
                    12.0
                } else {
                    8.0
                };
                sc += if vol_ratio <= 0.45 {
                    18.0
                } else if vol_ratio <= 0.6 {
                    12.0
                } else {
                    6.0
                };
                if pull_chg >= -9.0 {
                    sc += 10.0;
                } else if pull_chg >= -3.0 {
                    sc += 4.0;
                } else {
                    sc += 2.0;
                }
                if up_chg > -1.0 {
                    sc += 6.0;
                }
                if lower_shadow >= 0.3 {
                    sc += 5.0;
                }
                if doji <= 0.25 {
                    sc += 4.0;
                }
                let st = seal_time_seconds(ref_row.get("first_seal").and_then(Value::as_str));
                if st.map(|s| s < 1800).unwrap_or(false) {
                    sc += 4.0;
                }
                if let Some(t) = turn {
                    if (3.0..=15.0).contains(&t) {
                        sc += 4.0;
                    }
                }
                if env == "主升" {
                    sc += 6.0;
                } else if env == "发酵" {
                    sc += 3.0;
                }
                let sc = py_round(sc.min(100.0), 1);
                let dyn_mode = buy_mode(consecutive, lower_shadow, doji);
                let confirm_s = "次日竞价不深低开(>-1%)且量能不缩过度可竞价介入；高开>4%不追、跌破回调低点止损。".to_string();
                append_signal(
                    &mut signals,
                    d,
                    code,
                    name.clone(),
                    &dyn_mode,
                    kt.get("raw_close")
                        .filter(|v| !v.is_null())
                        .cloned()
                        .or_else(|| kt.get("close").cloned())
                        .unwrap_or(Value::Null),
                    sc,
                    &flags,
                    confirm_s,
                    ref_d,
                    consecutive,
                    pull_chg,
                    vol_ratio,
                    avg_ratio,
                    up_chg,
                    ref_amount,
                    env,
                );
                continue;
            } else {
                continue;
            }

            append_signal(
                &mut signals,
                d,
                code,
                name,
                mode,
                kt.get("raw_close")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .or_else(|| kt.get("close").cloned())
                    .unwrap_or(Value::Null),
                score_val,
                &flags,
                confirm,
                ref_d,
                consecutive,
                pull_chg,
                vol_ratio,
                avg_ratio,
                up_chg,
                ref_amount,
                env,
            );
        }
    }

    Ok(super::dedup_top_n(signals, top_n, dates.len()))
}

#[allow(clippy::too_many_arguments)]
fn append_signal(
    signals: &mut Vec<RowMap>,
    d: &str,
    code: &str,
    name: Value,
    mode: &str,
    price: Value,
    score: f64,
    flags: &std::collections::BTreeSet<String>,
    confirm: String,
    ref_d: &str,
    consecutive: i64,
    pull_chg: f64,
    vol_ratio: f64,
    avg_ratio: f64,
    up_chg: f64,
    ref_amount: f64,
    env: &str,
) {
    let meta_json = pack_meta(&[
        (
            "flags",
            Value::Array(flags.iter().map(|x| Value::from(x.as_str())).collect()),
        ),
        ("confirm", Value::from(confirm)),
        ("ref_date", Value::from(ref_d)),
        ("consecutive", Value::from(consecutive)),
        ("pullback_pct", Value::from(pull_chg)),
        ("vol_ratio", Value::from(py_round(vol_ratio, 2))),
        ("avg_vol_ratio", Value::from(avg_ratio)),
        ("pct", Value::from(up_chg)),
        ("amount", Value::from(ref_amount)),
        ("env", Value::from(env)),
    ]);
    let mut m = Map::new();
    m.insert("date".into(), Value::from(d));
    m.insert("code".into(), Value::from(code));
    m.insert("name".into(), name);
    m.insert("strategy".into(), Value::from(STRATEGY));
    m.insert("mode".into(), Value::from(mode));
    m.insert("price".into(), price);
    m.insert("score".into(), Value::from(score));
    m.insert("meta_json".into(), Value::from(meta_json));
    signals.push(m);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buy_mode_variants() {
        assert_eq!(buy_mode(1, 0.5, 0.3), "首板·缩量回调·企稳");
        assert_eq!(buy_mode(2, 0.1, 0.5), "二板·缩量回调");
        assert_eq!(buy_mode(3, 0.1, 0.2), "连板·缩量回调·企稳");
    }

    #[test]
    fn strategy_id_matches_source() {
        assert_eq!(STRATEGY, "limit-up-pullback");
    }
}
