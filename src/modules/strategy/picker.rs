//! 选股工作台/收益统计共用装配（对齐 `app/picker.py`）。
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::store;

use super::factors::{classify_cycle, py_round, py_slice_len, row_f64, row_text};
use super::registry::{run_strategy, strategy_label};
use super::repo;

/// 模式名里出现该关键词即为「回避」类信号（不可买）。
pub const AVOID_KEY: &str = "回避";

/// `picker.py::_row_map`：炸板池 → 涨停池覆盖 → 全市场快照兜底。
pub async fn row_map(state: &AppState, d: &str) -> AppResult<HashMap<String, RowMap>> {
    let mut rows: HashMap<String, RowMap> = HashMap::new();
    for x in store::get_pool(&state.db, "break", d, d).await? {
        if let Some(c) = x.get("code").and_then(Value::as_str) {
            rows.insert(c.to_string(), x);
        }
    }
    for x in store::get_pool(&state.db, "limit_up", d, d).await? {
        if let Some(c) = x.get("code").and_then(Value::as_str) {
            rows.insert(c.to_string(), x);
        }
    }
    for x in store::get_snapshot(&state.db, d).await? {
        if let Some(c) = x.get("code").and_then(Value::as_str) {
            rows.entry(c.to_string()).or_insert(x);
        }
    }
    Ok(rows)
}

/// `picker.py::_parse_meta`：解析失败按空对象处理。
pub fn parse_meta(raw: Option<&Value>) -> Map<String, Value> {
    let text = raw.and_then(Value::as_str).unwrap_or("");
    if text.is_empty() {
        return Map::new();
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// 同一策略内去重（同股同模式）并按评分降序，再按 Python 切片截断。
pub fn dedup_signals(signals: &[RowMap], top_n: i64) -> Vec<RowMap> {
    let mut sorted: Vec<RowMap> = signals.to_vec();
    sorted.sort_by(|a, b| {
        let sa = row_f64(a, "score").unwrap_or(0.0);
        let sb = row_f64(b, "score").unwrap_or(0.0);
        sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut uniq: Vec<RowMap> = Vec::new();
    for s in sorted {
        let k = (row_text(&s, "code"), row_text(&s, "mode"));
        if !seen.insert(k) {
            continue;
        }
        uniq.push(s);
    }
    let take = py_slice_len(uniq.len(), top_n);
    uniq.truncate(take);
    uniq
}

/// 无买点时的原因说明（空仓本身也是信息，龙空龙纪律要求看得见）。
pub fn empty_reason_of(strategy: &str, cycle: &str, uniq: &[RowMap]) -> String {
    if strategy == "long-kong-long" && cycle == "退潮" {
        return "退潮/冰点：龙空龙纪律——强制空仓，不参与跟风与抄底。".to_string();
    }
    if cycle == "退潮" {
        return "退潮/冰点：该策略在当前环境无合格买点，建议降低仓位或空仓。".to_string();
    }
    let all_avoid = !uniq.is_empty()
        && uniq.iter().all(|s| {
            s.get("mode")
                .and_then(Value::as_str)
                .map(|m| m.contains(AVOID_KEY))
                .unwrap_or(false)
        });
    if all_avoid {
        return "当日仅有『回避』类信号，无买点，建议空仓观察。".to_string();
    }
    "该交易日无符合所选策略的标的。".to_string()
}

/// 跑单策略并只取信号日 d 的结果（去重 + 评分降序 + 截断）。
pub async fn signals_for_date(
    state: &AppState,
    strategy: &str,
    d: &str,
    params: &Map<String, Value>,
    top_n: i64,
) -> Vec<RowMap> {
    let dates = match store::trading_dates(&state.db).await {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("picker: 读取交易日失败: {e}");
            return vec![];
        }
    };
    let Some(i) = dates.iter().position(|x| x == d) else {
        return vec![];
    };
    let ctx_from = if i > 0 {
        dates[i - 1].clone()
    } else {
        d.to_string()
    };
    let raw = match run_strategy(state, strategy, &ctx_from, d, params).await {
        Ok(v) => v,
        Err(e) => {
            // 真实异常不能静默变成「0 信号」——记录错误
            tracing::error!("picker: 策略 {strategy} @ {d} 运行失败: {e}");
            return vec![];
        }
    };
    let filtered: Vec<RowMap> = raw
        .into_iter()
        .filter(|z| z.get("date").and_then(Value::as_str) == Some(d))
        .collect();
    dedup_signals(&filtered, top_n)
}

/// 把策略信号装配成可执行选股清单。
#[allow(clippy::too_many_arguments)]
pub async fn build_picks(
    state: &AppState,
    strategy: &str,
    d: &str,
    uniq: &[RowMap],
    buy_timing: &str,
    include_avoid: bool,
    fetch_klines: bool,
) -> AppResult<Value> {
    if !uniq.is_empty() && fetch_klines {
        repo::ensure_signal_klines(state, uniq, 60, 1).await;
    }

    let rows = row_map(state, d).await?;
    let ov = crate::modules::review::daily_overview(state, d).await?;
    let cycle = classify_cycle(
        ov.get("zt_count").and_then(Value::as_i64).unwrap_or(0),
        ov.get("dt_count").and_then(Value::as_i64).unwrap_or(0),
        ov.get("seal_rate").and_then(Value::as_f64).unwrap_or(0.0),
        ov.get("max_height").and_then(Value::as_i64).unwrap_or(0),
        ov.get("amount_chg").and_then(Value::as_f64),
    );

    let missing_names: Vec<String> = uniq
        .iter()
        .filter(|s| {
            s.get("name")
                .and_then(Value::as_str)
                .map(|n| n.trim().is_empty())
                .unwrap_or(true)
        })
        .filter_map(|s| s.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    let name_fallback = if missing_names.is_empty() {
        HashMap::new()
    } else {
        repo::stock_name_map(&state.db, &missing_names).await?
    };

    let mut picks: Vec<Value> = Vec::new();
    for s in uniq {
        let code = s
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let row = rows.get(&code);
        let meta = parse_meta(s.get("meta_json"));
        let mode = s
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let tradeable = !mode.contains(AVOID_KEY);

        let kline =
            store::get_kline_adjust(&state.db, &code, "19000101", "21000101", "qfq", None).await?;
        let mut close: Option<f64> = None;
        let mut nopen: Option<f64> = None;
        let mut ndate: Option<String> = None;
        let mut next_gap_base: Option<f64> = None;
        for (i, r) in kline.iter().enumerate() {
            if r.get("date").and_then(Value::as_str) == Some(d) {
                close = row_f64(r, "raw_close").or_else(|| row_f64(r, "close"));
                if i + 1 < kline.len() {
                    next_gap_base = row_f64(&kline[i + 1], "ref_close");
                    ndate = kline[i + 1]
                        .get("date")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    nopen = row_f64(&kline[i + 1], "raw_open")
                        .or_else(|| row_f64(&kline[i + 1], "open"));
                }
                break;
            }
        }
        if close.is_none() {
            close = row
                .and_then(|r| row_f64(r, "price"))
                .filter(|v| *v != 0.0)
                .or_else(|| row_f64(s, "price").filter(|v| *v != 0.0));
        }
        let gap_base = next_gap_base.or(close);
        let gap = match (gap_base, nopen) {
            (Some(c), Some(o)) if c != 0.0 && o != 0.0 => Some(py_round((o / c - 1.0) * 100.0, 2)),
            _ => None,
        };

        let (ref_price, ref_label) = if buy_timing == "close" {
            (close, "尾盘/收盘参考价")
        } else {
            let label = if nopen.map(|o| o != 0.0).unwrap_or(false) {
                "次日开盘竞价"
            } else {
                "待次日竞价"
            };
            (nopen, label)
        };

        let mut name = s
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            name = name_fallback.get(&code).cloned().unwrap_or_default();
        }

        let s_strategy = s.get("strategy").and_then(Value::as_str);
        let label = match s_strategy {
            Some(st) => strategy_label(st),
            None => strategy_label(strategy),
        };

        let mut m = Map::new();
        m.insert(
            "strategy".into(),
            s.get("strategy").cloned().unwrap_or(Value::Null),
        );
        m.insert("strategy_label".into(), Value::from(label));
        m.insert("code".into(), Value::from(code));
        m.insert("name".into(), Value::from(name));
        m.insert("mode".into(), Value::from(mode));
        m.insert(
            "score".into(),
            s.get("score").cloned().unwrap_or(Value::Null),
        );
        let field =
            |key: &str| -> Value { row.and_then(|r| r.get(key)).cloned().unwrap_or(Value::Null) };
        m.insert("industry".into(), field("industry"));
        m.insert("consecutive".into(), field("consecutive"));
        m.insert("break_count".into(), field("break_count"));
        m.insert("turnover".into(), field("turnover"));
        m.insert("amount".into(), field("amount"));
        m.insert("seal_amt".into(), field("seal_amt"));
        m.insert("first_seal".into(), field("first_seal"));
        m.insert("pct".into(), field("pct"));
        m.insert(
            "close".into(),
            close.map(Value::from).unwrap_or(Value::Null),
        );
        m.insert(
            "ref_price".into(),
            ref_price.map(Value::from).unwrap_or(Value::Null),
        );
        m.insert("ref_label".into(), Value::from(ref_label));
        m.insert(
            "next_date".into(),
            ndate.map(Value::from).unwrap_or(Value::Null),
        );
        m.insert(
            "next_open".into(),
            nopen.map(Value::from).unwrap_or(Value::Null),
        );
        m.insert("gap".into(), gap.map(Value::from).unwrap_or(Value::Null));
        m.insert("tradeable".into(), Value::from(tradeable));
        m.insert(
            "confirm".into(),
            meta.get("confirm").cloned().unwrap_or(Value::Null),
        );
        picks.push(Value::Object(m));
    }

    if !include_avoid {
        picks.retain(|p| p.get("tradeable").and_then(Value::as_bool).unwrap_or(false));
    }

    let empty_reason = if picks.is_empty() {
        empty_reason_of(strategy, cycle, uniq)
    } else {
        String::new()
    };

    let mut out = Map::new();
    out.insert("date".into(), Value::from(d));
    out.insert("buy_timing".into(), Value::from(buy_timing));
    out.insert("cycle".into(), Value::from(cycle));
    let mut env = Map::new();
    for key in [
        "date",
        "zt_count",
        "dt_count",
        "zb_count",
        "seal_rate",
        "max_height",
        "promotion_rate",
        "amount",
        "amount_chg",
    ] {
        env.insert(key.into(), ov.get(key).cloned().unwrap_or(Value::Null));
    }
    out.insert("env".into(), Value::Object(env));
    out.insert("strategy".into(), Value::from(strategy));
    out.insert("count".into(), Value::from(picks.len() as i64));
    out.insert("empty_reason".into(), Value::from(empty_reason));
    out.insert("picks".into(), Value::Array(picks));
    Ok(Value::Object(out))
}

/// `picker.py::run_pick`：跑单策略并装配选股清单（POST /api/pick 任务体）。
#[allow(clippy::too_many_arguments)]
pub async fn run_pick(
    state: &AppState,
    strategy: &str,
    d: &str,
    buy_timing: &str,
    params: &Map<String, Value>,
    include_avoid: bool,
    top_n: i64,
) -> AppResult<Value> {
    let dates = store::trading_dates(&state.db).await?;
    if !dates.iter().any(|x| x == d) {
        return Err(AppError::Other(format!(
            "交易日 {d} 无数据，请先在『数据』页抓取"
        )));
    }
    let uniq = signals_for_date(state, strategy, d, params, top_n).await;
    build_picks(state, strategy, d, &uniq, buy_timing, include_avoid, true).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sig(code: &str, mode: &str, score: f64) -> RowMap {
        let mut m = Map::new();
        m.insert("code".into(), Value::from(code));
        m.insert("mode".into(), Value::from(mode));
        m.insert("score".into(), Value::from(score));
        m
    }

    #[test]
    fn dedup_keeps_best_and_orders_by_score() {
        let sigs = vec![
            sig("600000", "A", 70.0),
            sig("600001", "A", 90.0),
            sig("600000", "A", 95.0),
            sig("600000", "B", 80.0),
        ];
        let out = dedup_signals(&sigs, 60);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].get("score").and_then(Value::as_f64), Some(95.0));
        assert_eq!(out[1].get("score").and_then(Value::as_f64), Some(90.0));
        assert_eq!(out[2].get("score").and_then(Value::as_f64), Some(80.0));
        let out2 = dedup_signals(&sigs, 2);
        assert_eq!(out2.len(), 2);
    }

    #[test]
    fn dedup_negative_top_n_matches_python_slice() {
        let sigs = vec![sig("600000", "A", 70.0), sig("600001", "A", 90.0)];
        let out = dedup_signals(&sigs, -1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].get("code").and_then(Value::as_str), Some("600001"));
    }

    #[test]
    fn empty_reason_variants() {
        let avoid = vec![sig("600000", "诱多出货(回避)", 20.0)];
        assert!(empty_reason_of("stock-skill", "退潮", &avoid).contains("退潮"));
        assert!(empty_reason_of("long-kong-long", "退潮", &avoid).contains("强制空仓"));
        assert!(empty_reason_of("stock-skill", "震荡", &avoid).contains("回避"));
        assert_eq!(
            empty_reason_of("stock-skill", "震荡", &[]),
            "该交易日无符合所选策略的标的。"
        );
    }

    #[test]
    fn parse_meta_behaviour() {
        assert!(parse_meta(None).is_empty());
        assert!(parse_meta(Some(&json!("{bad"))).is_empty());
        assert!(parse_meta(Some(&json!(null))).is_empty());
        let m = parse_meta(Some(&json!(r#"{"confirm":"ok"}"#)));
        assert_eq!(m.get("confirm").and_then(Value::as_str), Some("ok"));
    }
}
