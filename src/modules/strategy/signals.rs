//! 当日选股快照（对齐 `app/routers/strategy.py::pick_perf_signals` 与
//! `app/picker.py::build_picks`）。
//!
//! 只读 15:25 跑批留下的快照（`pick_perf_snapshot` + `strategy_pick_perf`），
//! 不重跑策略；清单装配口径与源 `build_picks` 严格一致，保证「当天看到的票」
//! 与「统计里算收益的票」是同一批。
use std::collections::HashMap;

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::extract::ApiQuery;
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;
use crate::store;

use super::factors::py_round;
use super::STRATEGIES;

/// 模式名里出现该关键词即为「回避」类信号（不可买）。
const AVOID_KEY: &str = "回避";

#[derive(Debug, Deserialize)]
pub(super) struct SignalsQuery {
    date: String,
    strategy: String,
    #[serde(default)]
    buy_timing: Option<String>,
    #[serde(default)]
    include_avoid: Option<String>,
}

fn num_or_null(v: Option<f64>) -> Value {
    v.map(Value::from).unwrap_or(Value::Null)
}

fn row_field(row: Option<&RowMap>, key: &str) -> Value {
    row.and_then(|r| r.get(key)).cloned().unwrap_or(Value::Null)
}

fn strategy_label(id: &str) -> String {
    STRATEGIES
        .iter()
        .find(|(k, _, _)| *k == id)
        .map(|(_, label, _)| label.to_string())
        .unwrap_or_else(|| id.to_string())
}

/// `app/picker.py::_parse_meta`：解析失败一律当空对象（`meta.get("confirm")` 才不会炸）。
fn parse_meta(raw: Option<&Value>) -> Map<String, Value> {
    let text = raw.and_then(Value::as_str).unwrap_or("");
    if text.is_empty() {
        return Map::new();
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// `app/picker.py::empty_reason_of`：无买点时的原因说明（空仓本身也是信息）。
fn empty_reason_of(strategy: &str, cycle: &str, sigs: &[RowMap]) -> String {
    if strategy == "long-kong-long" && cycle == "退潮" {
        return "退潮/冰点：龙空龙纪律——强制空仓，不参与跟风与抄底。".to_string();
    }
    if cycle == "退潮" {
        return "退潮/冰点：该策略在当前环境无合格买点，建议降低仓位或空仓。".to_string();
    }
    let all_avoid = !sigs.is_empty()
        && sigs.iter().all(|s| {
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

/// 某信号日各策略的跑批留痕（`{strategy: row}`）。
async fn snapshots(state: &AppState, d: &str) -> AppResult<HashMap<String, RowMap>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT * FROM pick_perf_snapshot WHERE signal_date = ?",
        &[DbVal::text(d)],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let key = r.get("strategy").and_then(Value::as_str)?.to_string();
            Some((key, r))
        })
        .collect())
}

/// `app/data/store.py::stock_name_map`：按 900 个一批补名称（SQLite 变量上限）。
async fn name_map(state: &AppState, codes: &[String]) -> AppResult<HashMap<String, String>> {
    let mut todo: Vec<&str> = codes
        .iter()
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .collect();
    todo.sort_unstable();
    todo.dedup();
    let mut out: HashMap<String, String> = HashMap::new();
    for chunk in todo.chunks(900) {
        let ph = vec!["?"; chunk.len()].join(",");
        let binds: Vec<DbVal> = chunk.iter().map(|c| DbVal::text(*c)).collect();
        for r in db::fetch_all(
            &state.db,
            &format!("SELECT code, name FROM stock_list WHERE code IN ({ph})"),
            &binds,
        )
        .await?
        {
            if let (Some(c), Some(n)) = (
                r.get("code").and_then(Value::as_str),
                r.get("name").and_then(Value::as_str),
            ) {
                let n = n.trim();
                if !n.is_empty() {
                    out.insert(c.to_string(), n.to_string());
                }
            }
        }
    }
    Ok(out)
}

/// `app/picker.py::_row_map`：炸板池 → 涨停池覆盖 → 全市场快照兜底。
async fn row_map(state: &AppState, d: &str) -> AppResult<HashMap<String, RowMap>> {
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

/// `app/picker.py::build_picks` 的只读路径（`fetch_klines=False`）。
async fn build_picks(
    state: &AppState,
    strategy: &str,
    d: &str,
    sigs: &[RowMap],
    buy_timing: &str,
    include_avoid: bool,
) -> AppResult<Map<String, Value>> {
    let rows = row_map(state, d).await?;
    let ov = crate::modules::review::daily_overview(state, d).await?;
    let cycle = crate::modules::track::engine::classify_cycle(
        ov.get("zt_count").and_then(Value::as_i64).unwrap_or(0),
        ov.get("dt_count").and_then(Value::as_i64).unwrap_or(0),
        ov.get("seal_rate").and_then(Value::as_f64).unwrap_or(0.0),
        ov.get("max_height").and_then(Value::as_i64).unwrap_or(0),
        ov.get("amount_chg").and_then(Value::as_f64),
    );

    let missing: Vec<String> = sigs
        .iter()
        .filter(|s| {
            s.get("name")
                .and_then(Value::as_str)
                .map(|n| n.trim().is_empty())
                .unwrap_or(true)
        })
        .filter_map(|s| s.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    let names = name_map(state, &missing).await?;

    let mut picks: Vec<Value> = Vec::new();
    for s in sigs {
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

        // 日线用于：当日收盘价、次日开盘价（竞价参考价）、次日高开幅度
        let kline = store::get_kline(&state.db, &code, "19000101", "21000101").await?;
        let mut close: Option<f64> = None;
        let mut nopen: Option<f64> = None;
        let mut ndate: Option<String> = None;
        for (i, r) in kline.iter().enumerate() {
            if r.get("date").and_then(Value::as_str) == Some(d) {
                close = r.get("close").and_then(Value::as_f64);
                if i + 1 < kline.len() {
                    ndate = kline[i + 1]
                        .get("date")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    nopen = kline[i + 1].get("open").and_then(Value::as_f64);
                }
                break;
            }
        }
        if close.is_none() {
            // 日线未覆盖该日：退回池内价格（`or` 语义下 0 视为缺失）
            close = row
                .and_then(|r| r.get("price"))
                .and_then(Value::as_f64)
                .filter(|v| *v != 0.0)
                .or_else(|| s.get("price").and_then(Value::as_f64).filter(|v| *v != 0.0));
        }
        let gap = match (close, nopen) {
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

        let name = s
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let name = if name.is_empty() {
            names.get(&code).cloned().unwrap_or_default()
        } else {
            name
        };

        let mut m = Map::new();
        m.insert("strategy".into(), Value::from(strategy));
        m.insert(
            "strategy_label".into(),
            Value::from(strategy_label(strategy)),
        );
        m.insert("code".into(), Value::from(code));
        m.insert("name".into(), Value::from(name));
        m.insert("mode".into(), Value::from(mode));
        m.insert(
            "score".into(),
            s.get("score").cloned().unwrap_or(Value::Null),
        );
        m.insert("industry".into(), row_field(row, "industry"));
        m.insert("consecutive".into(), row_field(row, "consecutive"));
        m.insert("break_count".into(), row_field(row, "break_count"));
        m.insert("turnover".into(), row_field(row, "turnover"));
        m.insert("amount".into(), row_field(row, "amount"));
        m.insert("seal_amt".into(), row_field(row, "seal_amt"));
        m.insert("first_seal".into(), row_field(row, "first_seal"));
        m.insert("pct".into(), row_field(row, "pct"));
        m.insert("close".into(), num_or_null(close));
        m.insert("ref_price".into(), num_or_null(ref_price));
        m.insert("ref_label".into(), Value::from(ref_label));
        m.insert(
            "next_date".into(),
            ndate.map(Value::from).unwrap_or(Value::Null),
        );
        m.insert("next_open".into(), num_or_null(nopen));
        m.insert("gap".into(), num_or_null(gap));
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
        empty_reason_of(strategy, cycle, sigs)
    } else {
        String::new()
    };

    let mut out = Map::new();
    out.insert("date".into(), Value::from(d));
    out.insert("buy_timing".into(), Value::from(buy_timing));
    out.insert("cycle".into(), Value::from(cycle));
    out.insert(
        "env".into(),
        json!({
            "date": ov.get("date").cloned().unwrap_or(Value::Null),
            "zt_count": ov.get("zt_count").cloned().unwrap_or(Value::Null),
            "dt_count": ov.get("dt_count").cloned().unwrap_or(Value::Null),
            "zb_count": ov.get("zb_count").cloned().unwrap_or(Value::Null),
            "seal_rate": ov.get("seal_rate").cloned().unwrap_or(Value::Null),
            "max_height": ov.get("max_height").cloned().unwrap_or(Value::Null),
            "promotion_rate": ov.get("promotion_rate").cloned().unwrap_or(Value::Null),
            "amount": ov.get("amount").cloned().unwrap_or(Value::Null),
            "amount_chg": ov.get("amount_chg").cloned().unwrap_or(Value::Null),
        }),
    );
    out.insert("strategy".into(), Value::from(strategy));
    out.insert("count".into(), Value::from(picks.len() as i64));
    out.insert("empty_reason".into(), Value::from(empty_reason));
    out.insert("picks".into(), Value::Array(picks));
    Ok(out)
}

/// 当日选股清单：读 15:25 跑批快照，不重跑策略。
///
/// 快照缺失（当天还没跑，或该日不在滚动窗口内）时返回 `source=none`，
/// 前端据此回落到手动「运行策略」。
pub(super) async fn signals(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<SignalsQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    // 源里 buy_timing 只与 "close" 比较，空串等价于 auction，原样回显
    let buy_timing = q.buy_timing.unwrap_or_else(|| "auction".to_string());
    let include_avoid = crate::modules::strategy::parse_query_bool(
        q.include_avoid.as_deref(),
        true,
        "include_avoid",
    )?;

    let snaps = snapshots(&state, &q.date).await?;
    let mut ran: Vec<String> = snaps.keys().cloned().collect();
    ran.sort();

    let snap = match snaps.get(&q.strategy) {
        None => {
            return Ok(success(json!({
                "date": q.date,
                "strategy": q.strategy,
                "source": "none",
                "ran_strategies": ran,
                "picks": [],
                "count": 0,
                "empty_reason": "",
            })));
        }
        Some(s) => s.clone(),
    };

    let rows = db::fetch_all(
        &state.db,
        "SELECT * FROM strategy_pick_perf WHERE signal_date = ? AND strategy = ? \
         ORDER BY signal_date, strategy, score DESC LIMIT 1000",
        &[DbVal::text(&q.date), DbVal::text(&q.strategy)],
    )
    .await?;
    let sigs: Vec<RowMap> = rows
        .iter()
        .map(|r| {
            let mut m = Map::new();
            m.insert("strategy".into(), Value::from(q.strategy.clone()));
            m.insert("code".into(), r.get("code").cloned().unwrap_or(Value::Null));
            m.insert("name".into(), r.get("name").cloned().unwrap_or(Value::Null));
            m.insert(
                "mode".into(),
                Value::from(r.get("mode").and_then(Value::as_str).unwrap_or("")),
            );
            m.insert(
                "score".into(),
                r.get("score").cloned().unwrap_or(Value::Null),
            );
            m.insert(
                "meta_json".into(),
                r.get("meta_json").cloned().unwrap_or(Value::Null),
            );
            m
        })
        .collect();

    let mut out = build_picks(
        &state,
        &q.strategy,
        &q.date,
        &sigs,
        &buy_timing,
        include_avoid,
    )
    .await?;

    out.insert("source".into(), Value::from("snapshot"));
    let snap_at = snap
        .get("updated_at")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            snap.get("created_at")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_string);
    out.insert(
        "snapshot_at".into(),
        snap_at.map(Value::from).unwrap_or(Value::Null),
    );

    // 只有「无票」或「全是回避类」才算空仓：有可买票时不能挂空仓文案，
    // 否则会出现「列表里有票、旁边却写着强制空仓」的自相矛盾
    let has_tradeable = out
        .get("picks")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .any(|p| p.get("tradeable").and_then(Value::as_bool).unwrap_or(false))
        })
        .unwrap_or(false);
    if has_tradeable {
        out.insert("empty_reason".into(), Value::from(""));
    } else {
        let cur = out
            .get("empty_reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if cur.is_empty() {
            let snap_reason = snap
                .get("empty_reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            out.insert("empty_reason".into(), Value::from(snap_reason));
        }
    }
    out.insert("ran_strategies".into(), json!(ran));

    Ok(success(Value::Object(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(mode: &str) -> RowMap {
        let mut m = Map::new();
        m.insert("code".into(), Value::from("600000"));
        m.insert("mode".into(), Value::from(mode));
        m
    }

    #[test]
    fn empty_reason_prefers_retreat_discipline() {
        assert!(
            empty_reason_of("long-kong-long", "退潮", &[sig("龙·总龙头主升")]).contains("强制空仓")
        );
        assert!(empty_reason_of("stock-skill", "退潮", &[sig("弱转强")]).contains("退潮"));
    }

    #[test]
    fn empty_reason_flags_all_avoid() {
        assert!(empty_reason_of("stock-skill", "震荡", &[sig("诱多出货(回避)")]).contains("回避"));
        assert!(!empty_reason_of("stock-skill", "震荡", &[sig("弱转强")]).contains("回避"));
    }

    #[test]
    fn parse_meta_tolerates_bad_json() {
        assert!(parse_meta(Some(&Value::from("{bad"))).is_empty());
        assert!(parse_meta(Some(&Value::from("[1,2]"))).is_empty());
        assert!(parse_meta(None).is_empty());
        let ok = parse_meta(Some(&Value::from(r#"{"confirm":true}"#)));
        assert_eq!(ok.get("confirm").and_then(Value::as_bool), Some(true));
    }
}
