//! money-flow 龙头资金接力选股（对齐 `app/strategy/money_flow.py`）。
use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use crate::modules::strategy::factors::{
    classify_cycle, is_st, is_tradable_board, limit_pct, pack_meta, param_i64, py_round,
    py_sum_f64, row_f64, row_i64, row_str,
};
use crate::modules::strategy::repo;

const STRATEGY: &str = "money-flow";
const MODE_CORE: &str = "龙头接力·三板主攻";
const MODE_HIGHBOARD: &str = "龙头接力·高标接力";
const MODE_FERMENT: &str = "龙头接力·发酵试探";
const MODE_EBB: &str = "龙头接力·退潮回避";
const MODE_TRAP: &str = "龙头接力·五板陷阱";
const CLUSTER_MIN: i64 = 3;

fn board_score(consec: i64) -> i64 {
    match consec.min(6) {
        1 => 6,
        2 => 10,
        3 => 22,
        4 => 18,
        5 => 4,
        6 => 16,
        _ => 6,
    }
}

async fn load_candles(
    state: &AppState,
    d: &str,
    dates: &[String],
    codes: &[String],
) -> AppResult<HashMap<String, Vec<RowMap>>> {
    let Some(i) = dates.iter().position(|x| x == d) else {
        return Ok(HashMap::new());
    };
    let start = dates[i.saturating_sub(60)].clone();
    repo::get_kline_series_many(
        &state.db,
        codes,
        &start,
        d,
        &["code", "date", "open", "high", "low", "close", "volume"],
    )
    .await
}

fn cluster_of(rows: &[RowMap]) -> HashMap<String, i64> {
    let mut cnt: HashMap<String, i64> = HashMap::new();
    for x in rows {
        let ind = row_str(x, "industry").unwrap_or_default();
        let ind = ind.trim().to_string();
        if !ind.is_empty() {
            *cnt.entry(ind).or_insert(0) += 1;
        }
    }
    let mut out = HashMap::new();
    for x in rows {
        let code = row_str(x, "code").unwrap_or_default();
        let ind = row_str(x, "industry").unwrap_or_default();
        let ind = ind.trim().to_string();
        let n = if ind.is_empty() {
            0
        } else {
            cnt.get(&ind).copied().unwrap_or(0)
        };
        out.insert(code, n);
    }
    out
}

fn board_count(klines: &[RowMap], code: &str, name: &str) -> i64 {
    let lmt = limit_pct(code, name);
    let thr = (lmt - 0.4) / 100.0;
    let mut n = 0i64;
    for a in (1..klines.len()).rev() {
        let c = row_f64(&klines[a], "close").unwrap_or(0.0);
        let p = row_f64(&klines[a - 1], "close").unwrap_or(0.0);
        if p != 0.0 && (c / p - 1.0) >= thr {
            n += 1;
        } else {
            break;
        }
    }
    n
}

fn parse_first_seal_sec(fs: &str) -> Option<i64> {
    if fs.len() < 6 {
        return None;
    }
    let h = fs.get(0..2)?.parse::<i64>().ok()?;
    let m = fs.get(2..4)?.parse::<i64>().ok()?;
    let s = fs.get(4..6)?.parse::<i64>().ok()?;
    Some(h * 3600 + m * 60 + s)
}

#[allow(clippy::too_many_arguments)]
fn score_one(
    d: &str,
    code: &str,
    name: &str,
    klines: &[RowMap],
    extra: &RowMap,
    cycle: &str,
    seal_rate: f64,
    cluster: i64,
    min_consecutive: i64,
) -> Option<RowMap> {
    let cur = klines.last()?;
    let prev = klines.get(klines.len().checked_sub(2)?)?;
    let consec = board_count(klines, code, name);
    if consec < 1 {
        return None;
    }

    let lmt = limit_pct(code, name);
    let prev_close = row_f64(prev, "close").unwrap_or(0.0);
    let cur_close = row_f64(cur, "close").unwrap_or(0.0);
    let pct = if prev_close != 0.0 {
        (cur_close / prev_close - 1.0) * 100.0
    } else {
        0.0
    };
    if pct < lmt - 0.4 {
        return None;
    }

    let amount = row_f64(extra, "amount").unwrap_or(0.0);
    let turnover = row_f64(extra, "turnover").unwrap_or(0.0);
    let first_seal = row_str(extra, "first_seal").unwrap_or_default();
    let break_count = row_i64(extra, "break_count").unwrap_or(0);
    let seal_amt = row_f64(extra, "seal_amt");

    if consec < min_consecutive {
        return None;
    }

    let board = board_score(consec) as f64;
    let (mode, cap, tradeable): (&str, f64, bool) = if consec >= 5 {
        (MODE_TRAP, 45.0, false)
    } else if cycle == "退潮" {
        (MODE_EBB, 40.0, false)
    } else if consec == 3 {
        (MODE_CORE, 100.0, true)
    } else if consec >= 4 {
        (MODE_HIGHBOARD, 90.0, true)
    } else if cycle == "主升" || cycle == "发酵" {
        (MODE_FERMENT, 55.0, false)
    } else {
        return None;
    };

    let cyc = match cycle {
        "主升" | "发酵" => 6.0,
        "震荡" => 2.0,
        _ => -4.0,
    };
    let seal_pt = if seal_rate >= 65.0 {
        4.0
    } else if seal_rate >= 55.0 {
        2.0
    } else {
        -2.0
    };

    let mut money = 3.0;
    if amount >= 2_000_000_000.0 {
        money = 16.0;
    } else if amount >= 1_000_000_000.0 {
        money = 14.0;
    } else if amount >= 500_000_000.0 {
        money = 11.0;
    } else if amount >= 200_000_000.0 {
        money = 8.0;
    }
    if turnover > 40.0 {
        money -= 4.0;
    } else if turnover < 2.0 {
        money -= 2.0;
    }

    let mut qual = 4.0;
    if !first_seal.is_empty() {
        if let Some(sec) = parse_first_seal_sec(&first_seal) {
            if sec <= 9 * 3600 + 40 * 60 {
                qual += 5.0;
            } else if sec <= 10 * 3600 + 30 * 60 {
                qual += 3.0;
            }
        }
    }
    if break_count == 0 {
        qual += 3.0;
    } else if break_count <= 1 {
        qual += 1.0;
    }
    if let Some(sa) = seal_amt {
        if sa != 0.0 && amount != 0.0 && sa / amount >= 0.3 {
            qual += 3.0;
        }
    }

    let clu = if cluster >= CLUSTER_MIN {
        5.0
    } else if cluster == 2 {
        2.0
    } else {
        0.0
    };

    let volumes: Vec<f64> = klines
        .iter()
        .map(|r| row_f64(r, "volume").unwrap_or(0.0))
        .collect();
    let avg20 = if volumes.len() > 1 {
        let start = volumes.len().saturating_sub(21);
        let window = &volumes[start..volumes.len() - 1];
        let s: f64 = py_sum_f64(window.iter().copied());
        s / (window.len().max(1) as f64)
    } else {
        0.0
    };
    let vr = if avg20 > 0.0 {
        Some(volumes[volumes.len() - 1] / avg20)
    } else {
        None
    };
    let mut vol_pt = 5.0;
    if let Some(v) = vr {
        if v >= 4.0 {
            vol_pt = 1.0;
        } else if v >= 3.0 {
            vol_pt = 3.0;
        } else if v >= 1.5 {
            vol_pt = 5.0;
        } else if v >= 1.0 {
            vol_pt = 4.0;
        } else {
            vol_pt = 2.0;
        }
    }

    let score = py_round(
        cap.min(board + cyc + seal_pt + money + qual + clu + vol_pt),
        1,
    );

    let vol_ratio_val: Value = vr
        .map(|v| Value::from(py_round(v, 2)))
        .unwrap_or(Value::Null);
    let seal_amt_val: Value = seal_amt.map(Value::from).unwrap_or(Value::Null);
    let meta_json = pack_meta(&[
        ("d_board", Value::from(board as i64)),
        ("d_cycle", Value::from(py_round(cyc, 1))),
        ("d_money", Value::from(py_round(money, 1))),
        ("d_quality", Value::from(py_round(qual, 1))),
        ("d_cluster", Value::from(py_round(clu, 1))),
        ("d_volume", Value::from(py_round(vol_pt, 1))),
        ("board", Value::from(consec)),
        ("cycle", Value::from(cycle)),
        ("cluster", Value::from(cluster)),
        ("seal_rate", Value::from(seal_rate)),
        ("pct", Value::from(py_round(pct, 2))),
        (
            "amount",
            if amount != 0.0 {
                Value::from(amount)
            } else {
                Value::from(0i64)
            },
        ),
        (
            "turnover",
            if turnover != 0.0 {
                Value::from(py_round(turnover, 2))
            } else {
                Value::from(0i64)
            },
        ),
        ("break_count", Value::from(break_count)),
        ("first_seal", Value::from(first_seal)),
        ("seal_amt", seal_amt_val),
        ("vol_ratio", vol_ratio_val),
    ]);

    let mut m = Map::new();
    m.insert("date".into(), Value::from(d));
    m.insert("code".into(), Value::from(code));
    m.insert("name".into(), Value::from(name));
    m.insert("strategy".into(), Value::from(STRATEGY));
    m.insert("mode".into(), Value::from(mode));
    m.insert("score".into(), Value::from(score));
    m.insert(
        "price".into(),
        Value::from(
            row_f64(cur, "raw_close")
                .filter(|v| *v != 0.0)
                .unwrap_or(cur_close),
        ),
    );
    m.insert("tradeable".into(), Value::from(tradeable));
    m.insert("meta_json".into(), Value::from(meta_json));
    Some(m)
}

pub async fn run(
    state: &AppState,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    let min_consecutive =
        param_i64(params, "min_consecutive", 3).map_err(crate::error::AppError::Other)?;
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

    let mut signals: Vec<RowMap> = Vec::new();
    for d in &dates {
        let rows = store::get_pool(&state.db, "limit_up", d, d).await?;
        if rows.is_empty() {
            continue;
        }
        let codes: Vec<String> = rows
            .iter()
            .filter_map(|x| x.get("code").and_then(Value::as_str).map(str::to_string))
            .collect();
        let candles = load_candles(state, d, &all_dates, &codes).await?;
        let ov = crate::modules::review::daily_overview(state, d).await?;
        let cycle = classify_cycle(
            ov.get("zt_count").and_then(Value::as_i64).unwrap_or(0),
            ov.get("dt_count").and_then(Value::as_i64).unwrap_or(0),
            ov.get("seal_rate").and_then(Value::as_f64).unwrap_or(0.0),
            ov.get("max_height").and_then(Value::as_i64).unwrap_or(0),
            ov.get("amount_chg").and_then(Value::as_f64),
        );
        let cluster = cluster_of(&rows);
        let seal_rate = ov.get("seal_rate").and_then(Value::as_f64).unwrap_or(0.0);

        for x in &rows {
            let code = row_str(x, "code").unwrap_or_default();
            let name = row_str(x, "name").unwrap_or_default();
            if code.is_empty() || !is_tradable_board(&code) || is_st(Some(&name)) {
                continue;
            }
            let klines = candles.get(&code).map(|v| v.as_slice()).unwrap_or(&[]);
            if klines.len() < 22 {
                continue;
            }
            if let Some(sig) = score_one(
                d,
                &code,
                &name,
                klines,
                x,
                cycle,
                seal_rate,
                cluster.get(&code).copied().unwrap_or(1),
                min_consecutive,
            ) {
                signals.push(sig);
            }
        }
    }

    Ok(super::dedup_top_n(signals, top_n, dates.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_score_table() {
        assert_eq!(board_score(1), 6);
        assert_eq!(board_score(3), 22);
        assert_eq!(board_score(5), 4);
        assert_eq!(board_score(6), 16);
        assert_eq!(board_score(9), 16);
    }

    #[test]
    fn board_count_counts_consecutive_limit_ups() {
        let mk = |c: f64| {
            let mut m = Map::new();
            m.insert("close".into(), Value::from(c));
            m
        };
        let kl = vec![mk(10.0), mk(11.0), mk(12.1)];
        assert_eq!(board_count(&kl, "600000", ""), 2);
        // 最后一根不是涨停 → 0（与 Python 倒序遇到非涨停即 break 一致）
        let kl2 = vec![mk(10.0), mk(11.0), mk(12.1), mk(12.0)];
        assert_eq!(board_count(&kl2, "600000", ""), 0);
        // 创业板 20% 阈值：11/10=10% 不算涨停
        assert_eq!(board_count(&kl, "300000", ""), 0);
    }

    #[test]
    fn cluster_counts_trimmed_industry() {
        let mk = |code: &str, ind: &str| {
            let mut m = Map::new();
            m.insert("code".into(), Value::from(code));
            m.insert("industry".into(), Value::from(ind));
            m
        };
        let rows = vec![
            mk("600000", " 半导体 "),
            mk("600001", "半导体"),
            mk("600002", "银行"),
            mk("600003", ""),
        ];
        let c = cluster_of(&rows);
        assert_eq!(c.get("600000"), Some(&2));
        assert_eq!(c.get("600002"), Some(&1));
        assert_eq!(c.get("600003"), Some(&0));
    }

    #[test]
    fn seal_time_parse() {
        assert_eq!(parse_first_seal_sec("093000"), Some(9 * 3600 + 30 * 60));
        assert_eq!(parse_first_seal_sec("09"), None);
        assert_eq!(parse_first_seal_sec("aa0030"), None);
    }
}
