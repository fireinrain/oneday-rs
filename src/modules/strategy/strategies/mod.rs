//! 9 个选股策略实现（逐文件对齐 `app/strategy/*.py`）。
pub mod closing_5pct;
pub mod limit_up_pullback;
pub mod long_kong_long;
pub mod ma_break;
pub mod money_flow;
pub mod stock_skill;
pub mod trend_resonance;
pub mod xuanxue_wuxing;
pub mod zhaban_dip_buy;

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::db::RowMap;
use crate::state::AppState;
use crate::store;

use super::factors::{classify_cycle, is_st, py_round, py_slice_len, row_f64, row_text};

/// 与源完全一致的「去重 + 评分降序 + 截断」收尾逻辑。
pub(super) fn dedup_top_n(signals: Vec<RowMap>, top_n: i64, len_dates: usize) -> Vec<RowMap> {
    if top_n == 0 {
        return signals;
    }
    let mut sorted = signals;
    sorted.sort_by(|a, b| {
        let sa = row_f64(a, "score").unwrap_or(0.0);
        let sb = row_f64(b, "score").unwrap_or(0.0);
        sb.partial_cmp(&sa)
            .unwrap_or(Ordering::Equal)
            .then_with(|| row_text(a, "date").cmp(&row_text(b, "date")))
    });
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut out: Vec<RowMap> = Vec::new();
    for s in sorted {
        let k = (
            row_text(&s, "code"),
            row_text(&s, "mode"),
            row_text(&s, "date"),
        );
        if !seen.insert(k) {
            continue;
        }
        out.push(s);
    }
    let limit = py_slice_len(out.len(), top_n.saturating_mul(len_dates as i64));
    out.truncate(limit);
    out
}

/// `limit_up_pullback._env` / `zhaban_dip_buy._env`：同口径情绪周期定位。
pub(super) async fn market_env(
    state: &AppState,
    d: &str,
    lu_map: &HashMap<String, Vec<RowMap>>,
    br_map: &HashMap<String, Vec<RowMap>>,
    dn_map: &HashMap<String, Vec<RowMap>>,
    all_dates: &[String],
) -> &'static str {
    let count_non_st = |rows: &[RowMap]| -> i64 {
        rows.iter()
            .filter(|x| !is_st(x.get("name").and_then(Value::as_str)))
            .count() as i64
    };
    let zt = count_non_st(lu_map.get(d).map(|v| v.as_slice()).unwrap_or(&[]));
    let zb = count_non_st(br_map.get(d).map(|v| v.as_slice()).unwrap_or(&[]));
    let dn_n = count_non_st(dn_map.get(d).map(|v| v.as_slice()).unwrap_or(&[]));
    let attempt = zt + zb;
    let seal_rate = if attempt != 0 {
        py_round(zt as f64 / attempt as f64 * 100.0, 1)
    } else {
        0.0
    };
    let max_height = lu_map
        .get(d)
        .map(|rows| {
            rows.iter()
                .filter(|x| !is_st(x.get("name").and_then(Value::as_str)))
                .map(|x| {
                    let c = x.get("consecutive").and_then(Value::as_i64).unwrap_or(0);
                    if c == 0 {
                        1
                    } else {
                        c
                    }
                })
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);

    let mut amt_chg: Option<f64> = None;
    if let (Some(first), Some(last)) = (all_dates.first(), all_dates.last()) {
        if let Ok(amt_map) = store::get_market_amount(&state.db, first, last).await {
            if let Some(i) = all_dates.iter().position(|x| x == d) {
                let cur = amt_map.get(d).and_then(|r| row_f64(r, "total_amount"));
                let pre = if i > 0 {
                    all_dates
                        .get(i - 1)
                        .and_then(|pd| amt_map.get(pd))
                        .and_then(|r| row_f64(r, "total_amount"))
                } else {
                    None
                };
                if let (Some(c), Some(p)) = (cur, pre) {
                    if p != 0.0 {
                        amt_chg = Some(py_round(c - p, 0));
                    }
                }
            }
        }
    }
    classify_cycle(zt, dn_n, seal_rate, max_height, amt_chg)
}
