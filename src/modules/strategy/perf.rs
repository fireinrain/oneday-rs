//! 选股次日收益统计的只读聚合（对齐 `app/data/store.py` 的 `pick_perf_summary`、
//! `pick_perf_overlap`、`pick_perf_dates`、`pick_perf_counts`、
//! `pending_pick_perf_reason_counts`）。
//!
//! 仅覆盖 `GET /api/pick-perf/summary`。跑批与回填（`POST /api/pick-perf/run`、
//! `GET /api/pick-perf/reconcile`、`GET /api/pick-perf/signals`）依赖选股引擎，仍待迁移。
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

use super::factors::py_round;
use super::STRATEGIES;

/// 4 种买卖组合：竞价买→竞价卖 / 竞价买→尾盘卖 / 尾盘买→竞价卖 / 尾盘买→尾盘卖。
const COMBOS: [&str; 4] = ["r_oo", "r_oc", "r_co", "r_cc"];
/// 独立(日期,票)数低于此值时胜率不具统计意义（与源 `_MIN_SAMPLE_PAIRS` 一致）。
const MIN_SAMPLE_PAIRS: i64 = 30;

#[derive(Debug, Deserialize, Default)]
pub(super) struct SummaryQuery {
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
    #[serde(default)]
    include_avoid: Option<String>,
}

fn as_i64(v: Option<&Value>) -> i64 {
    v.and_then(Value::as_i64).unwrap_or(0)
}

fn as_f64(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
}

/// 汇总口径：已完成 + 可选区间 + 可买（`tradeable=1 AND COALESCE(untradable,0)=0`）。
///
/// `untradable` 是后加列且无默认值，旧库存量行为 NULL；SQL 三值逻辑下
/// `untradable=0` 会把它们全部排除，故必须写 `COALESCE(...,0)=0`。
fn summary_where(start: &str, end: &str, only_tradeable: bool) -> (String, Vec<DbVal>) {
    let mut clauses: Vec<&str> = vec!["status='done'"];
    let mut binds: Vec<DbVal> = Vec::new();
    if !start.is_empty() {
        clauses.push("signal_date>=?");
        binds.push(DbVal::text(start));
    }
    if !end.is_empty() {
        clauses.push("signal_date<=?");
        binds.push(DbVal::text(end));
    }
    if only_tradeable {
        clauses.push("tradeable=1 AND COALESCE(untradable,0)=0");
    }
    (format!(" WHERE {}", clauses.join(" AND ")), binds)
}

/// 页头计数口径：与源 `_pick_perf_filters` 一致，只加 `tradeable=1`（不含 untradable 判定）。
fn counts_where(start: &str, end: &str, only_tradeable: bool) -> (String, Vec<DbVal>) {
    let mut clauses: Vec<&str> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    if !start.is_empty() {
        clauses.push("signal_date>=?");
        binds.push(DbVal::text(start));
    }
    if !end.is_empty() {
        clauses.push("signal_date<=?");
        binds.push(DbVal::text(end));
    }
    if only_tradeable {
        clauses.push("tradeable=1");
    }
    if clauses.is_empty() {
        (String::new(), binds)
    } else {
        (format!(" WHERE {}", clauses.join(" AND ")), binds)
    }
}

fn combo_select() -> String {
    let mut sel = String::new();
    for c in COMBOS {
        let net = &c[2..];
        sel.push_str(&format!(
            "COUNT({c}) AS n_{c}, AVG({c}) AS avg_{c}, \
             SUM(CASE WHEN {c} > 0 THEN 1 ELSE 0 END) AS win_{c}, \
             MAX({c}) AS best_{c}, MIN({c}) AS worst_{c}, AVG(n_{net}) AS net_{c}, "
        ));
    }
    sel
}

fn zero_combo() -> Value {
    json!({
        "n": 0,
        "avg": Value::Null,
        "net": Value::Null,
        "win_rate": Value::Null,
        "best": Value::Null,
        "worst": Value::Null,
    })
}

fn combo_labels() -> Value {
    json!({
        "r_oo": "竞价买→竞价卖",
        "r_oc": "竞价买→尾盘卖",
        "r_co": "尾盘买→竞价卖",
        "r_cc": "尾盘买→尾盘卖",
    })
}

/// 0 样本策略的行：补齐后「当天无信号」与「策略没配」在页面上才长得不一样。
fn zero_strategy_row(name: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("strategy".into(), Value::from(name));
    m.insert("total_rows".into(), Value::from(0));
    m.insert("unique_pairs".into(), Value::from(0));
    m.insert("days".into(), Value::from(0));
    m.insert("sample_ok".into(), Value::from(false));
    for c in COMBOS {
        m.insert(c.into(), zero_combo());
    }
    m
}

/// 把聚合行摊成源返回结构（每组合 n/avg/net/win_rate/best/worst）。
fn strategy_row(row: &RowMap) -> Map<String, Value> {
    let strategy = row
        .get("strategy")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let unique_pairs = as_i64(row.get("unique_pairs"));
    let mut m = Map::new();
    m.insert("strategy".into(), Value::from(strategy));
    m.insert(
        "total_rows".into(),
        Value::from(as_i64(row.get("total_rows"))),
    );
    m.insert("unique_pairs".into(), Value::from(unique_pairs));
    m.insert("days".into(), Value::from(as_i64(row.get("days"))));
    m.insert(
        "sample_ok".into(),
        Value::from(unique_pairs >= MIN_SAMPLE_PAIRS),
    );
    for c in COMBOS {
        let n = as_i64(row.get(&format!("n_{c}")));
        let obj = if n <= 0 {
            zero_combo()
        } else {
            let avg = as_f64(row.get(&format!("avg_{c}"))).map(|v| py_round(v, 3));
            let net = as_f64(row.get(&format!("net_{c}"))).map(|v| py_round(v, 3));
            let win = as_i64(row.get(&format!("win_{c}")));
            let best = as_f64(row.get(&format!("best_{c}"))).map(|v| py_round(v, 2));
            let worst = as_f64(row.get(&format!("worst_{c}"))).map(|v| py_round(v, 2));
            json!({
                "n": n,
                "avg": avg.map(Value::from).unwrap_or(Value::Null),
                "net": net.map(Value::from).unwrap_or(Value::Null),
                "win_rate": Value::from(py_round(win as f64 / n as f64 * 100.0, 1)),
                "best": best.map(Value::from).unwrap_or(Value::Null),
                "worst": worst.map(Value::from).unwrap_or(Value::Null),
            })
        };
        m.insert(c.into(), obj);
    }
    m
}

/// 策略两两重叠度（可买口径，与汇总严格一致）。
async fn overlap(state: &AppState, start: &str, end: &str) -> AppResult<Vec<Value>> {
    let mut w = String::from(
        " WHERE a.status='done' AND a.tradeable=1 AND COALESCE(a.untradable,0)=0 \
         AND b.status='done' AND b.tradeable=1 AND COALESCE(b.untradable,0)=0",
    );
    let mut binds: Vec<DbVal> = Vec::new();
    if !start.is_empty() {
        w.push_str(" AND a.signal_date>=?");
        binds.push(DbVal::text(start));
    }
    if !end.is_empty() {
        w.push_str(" AND a.signal_date<=?");
        binds.push(DbVal::text(end));
    }
    let rows = db::fetch_all(
        &state.db,
        &format!(
            "SELECT a.strategy AS s1, b.strategy AS s2, COUNT(*) AS {both} \
             FROM strategy_pick_perf a JOIN strategy_pick_perf b \
             ON a.signal_date=b.signal_date AND a.code=b.code AND a.strategy<b.strategy{w} \
             GROUP BY a.strategy, b.strategy ORDER BY {both} DESC",
            both = crate::db::ident("both"),
        ),
        &binds,
    )
    .await?;

    let (where_, s_binds) = summary_where(start, end, true);
    let pair = crate::db::concat_sql(&["signal_date", "':'", "code"]);
    let singles = db::fetch_all(
        &state.db,
        &format!(
            "SELECT strategy, COUNT(DISTINCT {pair}) AS n \
             FROM strategy_pick_perf{where_} GROUP BY strategy"
        ),
        &s_binds,
    )
    .await?;
    let map: std::collections::HashMap<String, i64> = singles
        .iter()
        .filter_map(|r| {
            r.get("strategy")
                .and_then(Value::as_str)
                .map(|s| (s.to_string(), as_i64(r.get("n"))))
        })
        .collect();

    Ok(rows
        .iter()
        .map(|r| {
            let s1 = r.get("s1").and_then(Value::as_str).unwrap_or("");
            let s2 = r.get("s2").and_then(Value::as_str).unwrap_or("");
            let both = as_i64(r.get("both"));
            let n1 = map.get(s1).copied().unwrap_or(0);
            let n2 = map.get(s2).copied().unwrap_or(0);
            let base = if n1.min(n2) == 0 { 1 } else { n1.min(n2) };
            json!({
                "s1": s1, "s2": s2, "both": both, "n1": n1, "n2": n2,
                "pct": py_round(both as f64 / base as f64 * 100.0, 1),
            })
        })
        .collect())
}

/// pending 行按原因拆分（外加 done 总量做对照）。
async fn pending_reasons(state: &AppState) -> AppResult<Map<String, Value>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT status, COALESCE(pending_reason,'') AS reason, COUNT(*) AS n \
         FROM strategy_pick_perf GROUP BY status, reason",
        &[],
    )
    .await?;
    let mut out = Map::new();
    for r in rows {
        let status = r.get("status").and_then(Value::as_str).unwrap_or("");
        let reason = r.get("reason").and_then(Value::as_str).unwrap_or("");
        let n = as_i64(r.get("n"));
        if status == "done" {
            let cur = out.get("done").and_then(Value::as_i64).unwrap_or(0);
            out.insert("done".into(), Value::from(cur + n));
        } else {
            let key = if reason.is_empty() { "unknown" } else { reason };
            out.insert(key.into(), Value::from(n));
        }
    }
    Ok(out)
}

/// 分策略汇总 4 种买卖组合的平均收益/胜率（毛收益 + 成本后净收益）。
pub(super) async fn summary(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<SummaryQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let include_avoid =
        super::parse_query_bool(q.include_avoid.as_deref(), false, "include_avoid")?;
    let only_tradeable = !include_avoid;

    let (where_, binds) = summary_where(&q.start, &q.end, only_tradeable);
    let pair = crate::db::concat_sql(&["signal_date", "':'", "code"]);
    let rows = db::fetch_all(
        &state.db,
        &format!(
            "SELECT strategy, COUNT(*) AS total_rows, {}\
             COUNT(DISTINCT signal_date) AS days, \
             COUNT(DISTINCT {pair}) AS unique_pairs \
             FROM strategy_pick_perf{where_} GROUP BY strategy ORDER BY strategy",
            combo_select()
        ),
        &binds,
    )
    .await?;

    // 保持 SQL 顺序（ORDER BY strategy），供注册表外的策略追加时稳定排序。
    let ordered: Vec<(String, Map<String, Value>)> = rows
        .iter()
        .map(|r| {
            let m = strategy_row(r);
            let name = m
                .get("strategy")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            (name, m)
        })
        .collect();
    let db_rows: std::collections::HashMap<String, Map<String, Value>> =
        ordered.iter().cloned().collect();

    // 顺序与源一致：注册表策略按注册序在前（0 样本补空行），库中其它策略追加在后。
    let mut strategies: Vec<Value> = STRATEGIES
        .iter()
        .map(|(id, _, _)| {
            let m = db_rows
                .get(*id)
                .cloned()
                .unwrap_or_else(|| zero_strategy_row(id));
            Value::Object(m)
        })
        .collect();
    for (id, m) in ordered.iter() {
        if !STRATEGIES.iter().any(|(k, _, _)| k == id) {
            strategies.push(Value::Object(m.clone()));
        }
    }
    for v in strategies.iter_mut() {
        if let Some(obj) = v.as_object_mut() {
            obj.insert("combo_labels".into(), combo_labels());
        }
    }

    let (cwhere, cbinds) = counts_where(&q.start, &q.end, only_tradeable);
    let counts = db::fetch_one(
        &state.db,
        &format!(
            "SELECT COUNT(*) AS n, SUM(CASE WHEN status='done' THEN 1 ELSE 0 END) AS done \
             FROM strategy_pick_perf{cwhere}"
        ),
        &cbinds,
    )
    .await?
    .unwrap_or_default();
    let total = as_i64(counts.get("n"));
    let done = as_i64(counts.get("done"));

    let dates = db::fetch_all(
        &state.db,
        "SELECT DISTINCT signal_date FROM strategy_pick_perf ORDER BY signal_date",
        &[],
    )
    .await?
    .iter()
    .filter_map(|r| r.get("signal_date").cloned())
    .collect::<Vec<Value>>();

    Ok(success(json!({
        "start": q.start,
        "end": q.end,
        "include_avoid": include_avoid,
        "strategies": strategies,
        "overlap": overlap(&state, &q.start, &q.end).await?,
        "dates": dates,
        "counts": {"rows": total, "done": done, "pending": total - done},
        "pending": pending_reasons(&state).await?,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn py_round_matches_bankers_rounding() {
        assert_eq!(py_round(2.675, 2), 2.67);
        assert_eq!(py_round(0.125, 2), 0.12);
        assert_eq!(py_round(-1.5, 0), -2.0);
        assert_eq!(py_round(12.345, 3), 12.345);
    }

    #[test]
    fn zero_row_has_all_combos() {
        let m = zero_strategy_row("stock-skill");
        assert_eq!(m.len(), 5 + COMBOS.len());
        for c in COMBOS {
            let o = m.get(c).and_then(Value::as_object).expect("组合字段存在");
            assert_eq!(o.get("n").and_then(Value::as_i64), Some(0));
            assert!(o.get("avg").map(Value::is_null).unwrap_or(false));
        }
    }
}
