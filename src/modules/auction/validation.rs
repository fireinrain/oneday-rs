//! 历史 AQS v2 评分与后续可成交收益的验证（`auction.validation`）。
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use super::aqs::{self, fv, limit_down_locked, limit_up_locked, mfe_mae_pct, validation_summary};
use super::snapshot::assemble_items;
use super::store as astore;

const COST_BUY_PCT: f64 = 0.025 + 0.001 + 0.1;
const COST_SELL_PCT: f64 = 0.025 + 0.05 + 0.001 + 0.1;

fn round_to(x: f64, digits: i32) -> f64 {
    crate::modules::common::py_round(x, digits)
}

/// 成本后净收益率（%）。
fn net_pnl_pct(entry: f64, exit: f64) -> Option<f64> {
    if entry == 0.0 || exit == 0.0 {
        return None;
    }
    let gross = (exit / entry - 1.0) * 100.0;
    Some(round_to(gross - COST_BUY_PCT - COST_SELL_PCT, 3))
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

pub type ValidationProgress = dyn Fn(&str, usize, usize) + Send + Sync;

pub const VALIDATION_VERSION: i64 = 3;
const VALIDATION_RECENT_ZT_DAYS: i64 = 30;
const VALIDATION_DEFAULT_MAX: i64 = 120;
const VALIDATION_MAX_CAP: i64 = 240;
const VALIDATION_FAIL_COOLDOWN_SEC: u64 = 600;

#[derive(Clone)]
struct JobState {
    task_id: String,
    status: String,
    phase: String,
    done: i64,
    total: i64,
    progress: i64,
    max_dates: i64,
    reason: String,
    started_at: String,
    finished_at: Option<String>,
    error: Option<String>,
    computed_at: Option<String>,
}

fn job_cell() -> &'static Mutex<Option<JobState>> {
    static JOB: OnceLock<Mutex<Option<JobState>>> = OnceLock::new();
    JOB.get_or_init(|| Mutex::new(None))
}

fn failure_cell() -> &'static Mutex<Option<Instant>> {
    static FAIL: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    FAIL.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
pub(crate) static VALIDATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub fn reset_validation_runtime() {
    *job_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *failure_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn now_iso() -> String {
    crate::time::now_cn()
        .format("%Y-%m-%dT%H:%M:%S+08:00")
        .to_string()
}

fn normalize_max_dates(max_dates: i64) -> i64 {
    let n = if max_dates == 0 {
        VALIDATION_DEFAULT_MAX
    } else {
        max_dates
    };
    n.clamp(1, VALIDATION_MAX_CAP)
}

fn validation_method() -> Value {
    json!({
        "entry": "T 收盘",
        "exit": "T+1 收盘",
        "cost_roundtrip_pct": round_to(COST_BUY_PCT + COST_SELL_PCT, 3),
        "assumptions": [
            "T 日 9:25 信号产生后不以竞价成交价回填买入，按 T 日收盘价入场",
            "严格 T+1：T+1 日收盘价卖出，成本用 strategy/execution.py 同一套费率",
            "剔除不可交易/一字涨停买不进/一字跌停卖不出/缺日线样本",
            "样本池：只处理最近 30 个自然日内（以涨停池最新日期为终点）有过涨停的股票，其余不处理；同板/行业/相对强度等截面基准也只在样本池内计算",
        ],
    })
}

fn default_universe_info() -> Value {
    json!({
        "rule": format!("只处理最近 {VALIDATION_RECENT_ZT_DAYS} 个自然日内有涨停的股票"),
        "lookback_days": VALIDATION_RECENT_ZT_DAYS,
        "latest_limit_up_date": null,
        "window_start": null,
        "codes": 0,
    })
}

/// 历史验证样本池：最近 30 个自然日内（以涨停池最新日期为终点）有涨停的股票。
async fn validation_universe(state: &AppState) -> AppResult<(Value, HashSet<String>)> {
    let (latest, start, codes) =
        astore::recent_limit_up_codes(state, VALIDATION_RECENT_ZT_DAYS).await?;
    let info = json!({
        "rule": format!("只处理最近 {VALIDATION_RECENT_ZT_DAYS} 个自然日内有涨停的股票"),
        "lookback_days": VALIDATION_RECENT_ZT_DAYS,
        "latest_limit_up_date": if latest.is_empty() { Value::Null } else { Value::from(latest) },
        "window_start": if start.is_empty() { Value::Null } else { Value::from(start) },
        "codes": codes.len(),
    });
    Ok((info, codes.into_iter().collect()))
}

fn empty_validation_with(universe: Value) -> Value {
    let mut out = Map::new();
    out.insert("method".into(), validation_method());
    out.insert("universe".into(), universe);
    out.insert("dates".into(), json!([]));
    out.insert("used_dates".into(), json!([]));
    out.insert("snapshots_total".into(), json!(0));
    out.insert("excluded".into(), json!({}));
    for (k, v) in validation_summary(&[]) {
        out.insert(k, v);
    }
    Value::Object(out)
}

async fn empty_validation(state: &AppState) -> Value {
    let universe = match validation_universe(state).await {
        Ok((info, _)) => info,
        Err(_) => default_universe_info(),
    };
    empty_validation_with(universe)
}

fn job_public(st: Option<&JobState>) -> Value {
    let Some(st) = st else {
        return json!({
            "task_id": null,
            "status": "idle",
            "running": false,
            "phase": "idle",
            "done": 0,
            "total": 0,
            "progress": 0,
            "max_dates": null,
            "reason": null,
            "started_at": null,
            "finished_at": null,
            "error": null,
            "computed_at": null,
        });
    };
    json!({
        "task_id": st.task_id,
        "status": st.status,
        "running": st.status == "running",
        "phase": st.phase,
        "done": st.done,
        "total": st.total,
        "progress": st.progress,
        "max_dates": st.max_dates,
        "reason": st.reason,
        "started_at": st.started_at,
        "finished_at": st.finished_at,
        "error": st.error,
        "computed_at": st.computed_at,
    })
}

pub fn validation_job_state() -> Value {
    let guard = job_cell().lock().unwrap_or_else(|e| e.into_inner());
    job_public(guard.as_ref())
}

fn update_job(task_id: &str, f: impl FnOnce(&mut JobState)) {
    let mut guard = job_cell().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = guard.as_mut() {
        if st.task_id == task_id {
            f(st);
        }
    }
}

pub fn last_failure_elapsed() -> Option<std::time::Duration> {
    failure_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map(|t| t.elapsed())
}

fn mark_failure() {
    *failure_cell().lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

fn clear_failure() {
    *failure_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// 验证输入数据签名：快照日期/最后日期行数/日线最后日期/口径版本。
pub async fn validation_data_sig(state: &AppState) -> AppResult<String> {
    let all_dates = astore::call_auction_dates(state).await?;
    let latest = all_dates.last().cloned().unwrap_or_default();
    let first = all_dates.first().cloned().unwrap_or_default();
    let latest_rows = if latest.is_empty() {
        0
    } else {
        astore::call_auction_count_by_date(state, &latest).await?
    };
    let kline_dates = astore::get_kline_dates(state, Some(1)).await?;
    let kline_latest = kline_dates.last().cloned().unwrap_or_default();
    let (zt_latest, _zt_start, zt_codes) =
        astore::recent_limit_up_codes(state, VALIDATION_RECENT_ZT_DAYS).await?;
    Ok(format!(
        "v{VALIDATION_VERSION}:{}:{first}:{latest}:{latest_rows}:{kline_latest}:zt{VALIDATION_RECENT_ZT_DAYS}:{zt_latest}:{}",
        all_dates.len(),
        zt_codes.len()
    ))
}

fn recent_before(kline_dates: &[String], d: &str, n: usize) -> Vec<String> {
    let mut ds: Vec<String> = kline_dates
        .iter()
        .filter(|x| x.as_str() < d)
        .cloned()
        .collect();
    ds.sort();
    ds[ds.len().saturating_sub(n)..].to_vec()
}

/// 重算验证（纯计算，不读写持久化缓存）。
pub async fn compute_validation(
    state: &AppState,
    max_dates: i64,
    progress: Option<&ValidationProgress>,
) -> AppResult<Value> {
    let p = |phase: &str, done: usize, total: usize| {
        if let Some(cb) = progress {
            cb(phase, done, total);
        }
    };
    let all_dates = astore::call_auction_dates(state).await?;
    let cap = normalize_max_dates(max_dates) as usize;
    let mut dates: Vec<String> = all_dates[all_dates.len().saturating_sub(cap)..].to_vec();
    dates.sort();
    dates.dedup();
    if dates.is_empty() {
        return Ok(empty_validation(state).await);
    }
    p("preparing", 0, dates.len());

    let (universe_info, universe) = validation_universe(state).await?;
    if universe.is_empty() {
        let latest = universe_info
            .get("latest_limit_up_date")
            .and_then(Value::as_str)
            .unwrap_or("");
        tracing::info!(
            "竞价历史验证：最近 {} 个自然日内（涨停池最新 {latest}）无涨停股，跳过计算",
            VALIDATION_RECENT_ZT_DAYS
        );
        let mut out = empty_validation_with(universe_info);
        if let Value::Object(m) = &mut out {
            m.insert("dates".into(), json!(dates));
        }
        return Ok(out);
    }
    let all_codes = astore::call_auction_codes_for_dates(state, &dates).await?;
    let codes: Vec<String> = all_codes
        .into_iter()
        .filter(|c| universe.contains(c))
        .collect();
    let industry_map = {
        let mut m = HashMap::new();
        if !codes.is_empty() {
            m = astore::get_stock_industry(state, &codes)
                .await
                .unwrap_or_default();
        }
        m
    };

    let kline_dates = astore::get_kline_dates(state, Some(240)).await?;
    let first_date = dates.first().cloned().unwrap_or_default();
    let last_date = dates.last().cloned().unwrap_or_default();
    let before = recent_before(&kline_dates, &first_date, 30);
    let in_span: Vec<String> = kline_dates
        .iter()
        .filter(|x| x.as_str() >= first_date.as_str() && x.as_str() <= last_date.as_str())
        .cloned()
        .collect();
    let mut after: Vec<String> = kline_dates
        .iter()
        .filter(|x| x.as_str() > last_date.as_str())
        .cloned()
        .collect();
    after.sort();
    after.truncate(3);
    let mut span_set: HashSet<String> = HashSet::new();
    span_set.extend(before);
    span_set.extend(in_span);
    span_set.extend(after);
    let mut span: Vec<String> = span_set.into_iter().collect();
    span.sort();

    let mut klines_by_code: HashMap<String, Vec<RowMap>> = HashMap::new();
    let mut bar_maps: HashMap<String, HashMap<String, RowMap>> = HashMap::new();
    if !codes.is_empty() && !span.is_empty() {
        let maps = crate::store::get_klines_many_adjust(
            &state.db,
            &codes,
            &span[0],
            span.last().map(String::as_str).unwrap_or(""),
            "qfq",
        )
        .await?;
        for (c, m) in maps {
            if m.is_empty() {
                continue;
            }
            let bm: HashMap<String, RowMap> =
                m.iter().map(|(d, r)| (d.clone(), r.clone())).collect();
            let rows: Vec<RowMap> = m.into_values().collect();
            klines_by_code.insert(c.clone(), rows);
            bar_maps.insert(c, bm);
        }
    }

    let mut counted: Map<String, Value> = Map::from_iter(
        [
            "snapshot_rows",
            "not_recent_zt",
            "no_score",
            "not_rankable",
            "not_tradable",
            "no_next_trading_day",
            "missing_kline_t",
            "missing_kline_t1",
            "limit_up_locked_t",
            "limit_down_locked_t1",
            "bad_price",
            "used",
        ]
        .iter()
        .map(|k| (k.to_string(), json!(0))),
    );
    let bump = |counted: &mut Map<String, Value>, k: &str, n: i64| {
        let v = counted.get(k).and_then(Value::as_i64).unwrap_or(0);
        counted.insert(k.to_string(), json!(v + n));
    };
    let mut rows: Vec<RowMap> = Vec::new();
    let mut used_dates: HashSet<String> = HashSet::new();

    for (idx, d) in dates.iter().enumerate() {
        let day_res: AppResult<()> = async {
            let cur_all = astore::call_auction_rows(state, d).await?;
            let snapshot_rows = cur_all.len() as i64;
            bump(&mut counted, "snapshot_rows", snapshot_rows);
            let cur: Vec<RowMap> = cur_all
                .into_iter()
                .filter(|r| {
                    r.get("code")
                        .and_then(Value::as_str)
                        .map(|c| universe.contains(c))
                        .unwrap_or(false)
                })
                .collect();
            bump(
                &mut counted,
                "not_recent_zt",
                snapshot_rows - cur.len() as i64,
            );
            if cur.is_empty() {
                return Ok(());
            }
            let nxt = store::next_open_days(&state.db, d, 1).await?;
            let Some(t1) = nxt.first().cloned() else {
                bump(&mut counted, "no_next_trading_day", cur.len() as i64);
                return Ok(());
            };
            let hist_days = aqs::history_days(&all_dates, d, 5);
            let hist: Vec<RowMap> = astore::call_auction_rows_for_dates(state, &hist_days)
                .await?
                .into_iter()
                .filter(|r| {
                    r.get("code")
                        .and_then(Value::as_str)
                        .map(|c| universe.contains(c))
                        .unwrap_or(false)
                })
                .collect();
            let (prev_date, prev_map, sum5) = {
                let prev_date = hist_days.first().cloned();
                let mut prev_map: HashMap<String, RowMap> = HashMap::new();
                if let Some(pd) = &prev_date {
                    for r in &hist {
                        if r.get("date").and_then(Value::as_str) == Some(pd.as_str()) {
                            if let Some(c) = r.get("code").and_then(Value::as_str) {
                                prev_map.insert(c.to_string(), r.clone());
                            }
                        }
                    }
                }
                let mut sum5: HashMap<String, (i64, f64)> = HashMap::new();
                for r in &hist {
                    let Some(c) = r.get("code").and_then(Value::as_str) else {
                        continue;
                    };
                    let e = sum5.entry(c.to_string()).or_insert((0, 0.0));
                    if let Some(v) = fv(r, "vol") {
                        e.1 += v;
                        e.0 += 1;
                    }
                }
                (prev_date, prev_map, sum5)
            };
            let mut feat_klines: HashMap<String, Vec<RowMap>> = HashMap::new();
            for c in cur
                .iter()
                .filter_map(|r| r.get("code").and_then(Value::as_str))
            {
                if feat_klines.contains_key(c) {
                    continue;
                }
                let rs = klines_by_code.get(c).cloned().unwrap_or_default();
                let filtered: Vec<RowMap> = rs
                    .into_iter()
                    .filter(|r| r.get("date").and_then(Value::as_str).unwrap_or("") < d.as_str())
                    .collect();
                let start = filtered.len().saturating_sub(21);
                feat_klines.insert(c.to_string(), filtered[start..].to_vec());
            }
            let items = assemble_items(
                state,
                d,
                &cur,
                prev_date.as_deref(),
                &prev_map,
                &sum5,
                &feat_klines,
                &industry_map,
            )
            .await;
            for it in &items {
                if fv(it, "aqs_score").is_none() {
                    bump(&mut counted, "no_score", 1);
                    continue;
                }
                if !truthy(it.get("aqs_rankable")) {
                    bump(&mut counted, "not_rankable", 1);
                    continue;
                }
                if !truthy(it.get("aqs_tradable")) {
                    bump(&mut counted, "not_tradable", 1);
                    continue;
                }
                let code = it
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let empty = HashMap::new();
                let bm = bar_maps.get(&code).unwrap_or(&empty);
                let bar_t = bm.get(d);
                let bar_t1 = bm.get(&t1);
                let Some(bar_t) = bar_t else {
                    bump(&mut counted, "missing_kline_t", 1);
                    continue;
                };
                let Some(bar_t1) = bar_t1 else {
                    bump(&mut counted, "missing_kline_t1", 1);
                    continue;
                };
                let entry = fv(bar_t, "close");
                let exit_px = fv(bar_t1, "close");
                let (Some(entry), Some(exit_px)) = (entry, exit_px) else {
                    bump(&mut counted, "bad_price", 1);
                    continue;
                };
                if entry <= 0.0 || exit_px <= 0.0 {
                    bump(&mut counted, "bad_price", 1);
                    continue;
                }
                let raw_bar = |bar: &RowMap| -> RowMap {
                    let mut m = RowMap::new();
                    for k in ["open", "high", "low", "close"] {
                        let v = fv(bar, &format!("raw_{k}")).or_else(|| fv(bar, k));
                        m.insert(k.to_string(), v.map(Value::from).unwrap_or(Value::Null));
                    }
                    m
                };
                let raw_t = raw_bar(bar_t);
                let raw_t1 = raw_bar(bar_t1);
                let pre_t = fv(bar_t, "ref_close")
                    .filter(|v| *v != 0.0)
                    .or_else(|| fv(it, "pre_close"));
                if limit_up_locked(&code, &raw_t, pre_t) {
                    bump(&mut counted, "limit_up_locked_t", 1);
                    continue;
                }
                let pre_t1 = fv(bar_t1, "ref_close")
                    .filter(|v| *v != 0.0)
                    .or_else(|| fv(bar_t, "raw_close").filter(|v| *v != 0.0))
                    .or(Some(entry));
                if limit_down_locked(&code, &raw_t1, pre_t1) {
                    bump(&mut counted, "limit_down_locked_t1", 1);
                    continue;
                }
                let Some(ret) = net_pnl_pct(entry, exit_px) else {
                    bump(&mut counted, "bad_price", 1);
                    continue;
                };
                let (mfe, mae) = mfe_mae_pct(Some(entry), std::slice::from_ref(bar_t1));
                let mut row = RowMap::new();
                row.insert("date".into(), Value::from(d.clone()));
                row.insert("code".into(), Value::from(code));
                row.insert(
                    "score".into(),
                    Value::from(fv(it, "aqs_score").unwrap_or(0.0)),
                );
                row.insert(
                    "decile".into(),
                    it.get("aqs_decile").cloned().unwrap_or(Value::Null),
                );
                row.insert(
                    "candidate".into(),
                    Value::Bool(truthy(it.get("aqs_candidate"))),
                );
                row.insert("ret".into(), Value::from(ret));
                row.insert("mfe".into(), mfe.map(Value::from).unwrap_or(Value::Null));
                row.insert("mae".into(), mae.map(Value::from).unwrap_or(Value::Null));
                rows.push(row);
                bump(&mut counted, "used", 1);
                used_dates.insert(d.clone());
            }
            Ok(())
        }
        .await;
        p("scoring", idx + 1, dates.len());
        day_res?;
    }

    let mut used: Vec<String> = used_dates.into_iter().collect();
    used.sort();
    let summary = validation_summary(&rows);
    let mut out = Map::new();
    out.insert("method".into(), validation_method());
    out.insert("universe".into(), universe_info);
    out.insert("dates".into(), json!(dates));
    out.insert("used_dates".into(), json!(used));
    out.insert(
        "snapshots_total".into(),
        counted.get("snapshot_rows").cloned().unwrap_or(json!(0)),
    );
    out.insert("excluded".into(), Value::Object(counted));
    for (k, v) in summary {
        out.insert(k, v);
    }
    Ok(Value::Object(out))
}

async fn validation_worker(state: AppState, task_id: String, max_dates: i64) {
    let sig = validation_data_sig(&state).await;
    let tid_for_progress = task_id.clone();
    let progress = move |phase: &str, done: usize, total: usize| {
        let pct = if phase == "preparing" {
            5
        } else if phase == "scoring" {
            5 + (90.0 * done as f64 / total.max(1) as f64) as i64
        } else {
            return;
        };
        update_job(&tid_for_progress, |st| {
            st.phase = phase.to_string();
            st.done = done as i64;
            st.total = total as i64;
            st.progress = pct.min(99);
        });
    };
    let result = match sig {
        Ok(sig) => compute_validation(&state, max_dates, Some(&progress))
            .await
            .map(|r| (sig, r)),
        Err(e) => Err(e),
    };
    match result {
        Ok((sig, result)) => {
            update_job(&task_id, |st| {
                st.phase = "saving".into();
                st.progress = 97;
            });
            let computed_at = now_iso();
            match astore::save_call_auction_validation(
                &state,
                max_dates,
                VALIDATION_VERSION,
                &computed_at,
                &sig,
                &serde_json::to_string(&result).unwrap_or_else(|_| "{}".into()),
            )
            .await
            {
                Ok(()) => {
                    let dates_len = result
                        .get("dates")
                        .and_then(Value::as_array)
                        .map(|a| a.len() as i64)
                        .unwrap_or(0);
                    clear_failure();
                    update_job(&task_id, |st| {
                        let total = if st.total != 0 { st.total } else { dates_len };
                        let done = if st.done != 0 { st.done } else { total };
                        st.status = "done".into();
                        st.phase = "done".into();
                        st.done = done;
                        st.total = total;
                        st.progress = 100;
                        st.finished_at = Some(computed_at.clone());
                        st.computed_at = Some(computed_at.clone());
                        st.error = None;
                    });
                    tracing::info!(
                        "竞价历史验证后台计算完成 max_dates={max_dates} dates={} samples={}",
                        dates_len,
                        result.get("samples").unwrap_or(&serde_json::Value::Null)
                    );
                }
                Err(e) => {
                    mark_failure();
                    let iso = now_iso();
                    let msg: String = e.message().chars().take(300).collect();
                    update_job(&task_id, |st| {
                        st.status = "failed".into();
                        st.phase = "failed".into();
                        st.finished_at = Some(iso);
                        st.error = Some(msg.clone());
                        st.progress = st.progress.min(99);
                    });
                    tracing::warn!("竞价历史验证后台计算失败 max_dates={max_dates}: {msg}");
                }
            }
        }
        Err(e) => {
            mark_failure();
            let iso = now_iso();
            let msg: String = e.message().chars().take(300).collect();
            update_job(&task_id, |st| {
                st.status = "failed".into();
                st.phase = "failed".into();
                st.finished_at = Some(iso);
                st.error = Some(msg.clone());
                st.progress = st.progress.min(99);
            });
            tracing::warn!("竞价历史验证后台计算失败 max_dates={max_dates}: {msg}");
        }
    }
}

/// 启动（或复用）后台历史验证任务，立即返回任务状态快照（不阻塞等待）。
pub async fn start_validation_job(
    state: &AppState,
    max_dates: i64,
    force: bool,
    reason: &str,
) -> AppResult<Value> {
    let cap = normalize_max_dates(max_dates);
    {
        let guard = job_cell().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cur) = guard.as_ref() {
            if cur.status == "running" {
                let mut out = job_public(Some(cur));
                if let Value::Object(m) = &mut out {
                    m.insert("started".into(), json!(false));
                    m.insert(
                        "message".into(),
                        json!("已有历史验证任务在运行，请沿用当前任务轮询"),
                    );
                }
                return Ok(out);
            }
        }
    }
    if !force {
        if let Some(elapsed) = last_failure_elapsed() {
            if elapsed.as_secs() < VALIDATION_FAIL_COOLDOWN_SEC {
                let mut out = job_public(None);
                if let Value::Object(m) = &mut out {
                    m.insert("status".into(), json!("cooldown"));
                    m.insert("max_dates".into(), json!(cap));
                    m.insert("reason".into(), json!(reason));
                    m.insert("started".into(), json!(false));
                    m.insert("message".into(), json!("上次后台验证失败，冷却中"));
                }
                return Ok(out);
            }
        }
        if let Some(row) = astore::get_call_auction_validation(state, cap).await? {
            let ver = row
                .get("engine_version")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if ver == VALIDATION_VERSION {
                let sig = validation_data_sig(state).await.ok();
                let row_sig = row.get("data_sig").and_then(Value::as_str).unwrap_or("");
                if let Some(sig) = sig {
                    if row_sig == sig {
                        let mut out = job_public(None);
                        if let Value::Object(m) = &mut out {
                            m.insert("status".into(), json!("fresh"));
                            m.insert("max_dates".into(), json!(cap));
                            m.insert("reason".into(), json!(reason));
                            m.insert("started".into(), json!(false));
                            m.insert(
                                "computed_at".into(),
                                row.get("computed_at").cloned().unwrap_or(Value::Null),
                            );
                            m.insert("message".into(), json!("历史验证结果已是最新"));
                        }
                        return Ok(out);
                    }
                }
            }
        }
    }
    let now = crate::time::now_cn();
    let started_at = now.format("%Y-%m-%dT%H:%M:%S+08:00").to_string();
    let task_id = format!("av{}", now.format("%Y%m%d%H%M%S"));
    {
        let mut guard = job_cell().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cur) = guard.as_ref() {
            if cur.status == "running" {
                let mut out = job_public(Some(cur));
                if let Value::Object(m) = &mut out {
                    m.insert("started".into(), json!(false));
                    m.insert("message".into(), json!("已有历史验证任务在运行"));
                }
                return Ok(out);
            }
        }
        *guard = Some(JobState {
            task_id: task_id.clone(),
            status: "running".into(),
            phase: "preparing".into(),
            done: 0,
            total: 0,
            progress: 0,
            max_dates: cap,
            reason: reason.to_string(),
            started_at,
            finished_at: None,
            error: None,
            computed_at: None,
        });
        let mut initial = job_public(guard.as_ref());
        if let Value::Object(m) = &mut initial {
            m.insert("started".into(), json!(true));
        }
        drop(guard);
        let st = state.clone();
        let tid = task_id.clone();
        tokio::spawn(async move {
            validation_worker(st, tid, cap).await;
        });
        Ok(initial)
    }
}

/// 后台自动触发入口（采集后 / 收盘日更后 / 定时巡检）。
pub async fn schedule_validation_job(
    state: &AppState,
    max_dates: i64,
    reason: &str,
    force: bool,
) -> AppResult<Value> {
    start_validation_job(state, max_dates, force, reason).await
}

/// 只读后台预计算并持久化的历史验证结果（不在请求内同步重算）。
pub async fn validation(state: &AppState, max_dates: i64) -> AppResult<Value> {
    let cap = normalize_max_dates(max_dates);
    let row = astore::get_call_auction_validation(state, cap).await?;
    let sig = validation_data_sig(state).await.unwrap_or_default();
    let job = validation_job_state();
    if let Some(row) = row {
        let ver = row
            .get("engine_version")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if ver == VALIDATION_VERSION {
            let parsed = row
                .get("payload")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            if let Some(Value::Object(mut payload)) = parsed {
                let row_sig = row.get("data_sig").and_then(Value::as_str).unwrap_or("");
                payload.insert("ready".into(), json!(true));
                payload.insert(
                    "computed_at".into(),
                    row.get("computed_at").cloned().unwrap_or(Value::Null),
                );
                payload.insert("stale".into(), json!(row_sig != sig));
                payload.insert("job".into(), job);
                return Ok(Value::Object(payload));
            }
        }
    }
    let mut data = empty_validation(state).await;
    if let Value::Object(m) = &mut data {
        m.insert("ready".into(), json!(false));
        m.insert("computed_at".into(), Value::Null);
        m.insert("stale".into(), json!(true));
        m.insert("job".into(), job);
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_return_subtracts_roundtrip_cost() {
        assert_eq!(net_pnl_pct(10.0, 11.0), Some(9.698));
        assert_eq!(net_pnl_pct(10.0, 10.0), Some(-0.302));
        assert_eq!(net_pnl_pct(0.0, 10.0), None);
    }

    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    async fn test_state(tag: &str) -> AppState {
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "oneday-auction-val-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let url = format!("sqlite:///{}", dir.join("test.db").display());
        let cfg = crate::config::Config::for_test(&dir, url);
        AppState::new(cfg).await.unwrap()
    }

    async fn seed_snapshot(state: &AppState, date: &str, code: &str) {
        let mut row = RowMap::new();
        row.insert("date".into(), json!(date));
        row.insert("code".into(), json!(code));
        row.insert("name".into(), json!("测试"));
        row.insert("price".into(), json!(10.5));
        row.insert("pre_close".into(), json!(10.0));
        row.insert("gap_pct".into(), json!(5.0));
        row.insert("vol".into(), json!(100.0));
        row.insert("amount".into(), json!(105000.0));
        row.insert("float_mv".into(), json!(1e9));
        row.insert("free_float_mv".into(), json!(8e8));
        row.insert("turnover".into(), json!(0.5));
        row.insert("volume_ratio".into(), json!(1.2));
        row.insert("captured_at".into(), json!(format!("{date}092500")));
        crate::db::upsert_many(
            &state.db,
            "call_auction_snapshot",
            &[row],
            &["date", "code"],
        )
        .await
        .unwrap();
    }

    async fn seed_limit_up(state: &AppState, date: &str, codes: &[&str]) {
        let rows: Vec<RowMap> = codes
            .iter()
            .map(|code| {
                let mut row = RowMap::new();
                row.insert("date".into(), json!(date));
                row.insert("code".into(), json!(code));
                row.insert("name".into(), json!("测试"));
                row
            })
            .collect();
        crate::store::save_pool(&state.db, "limit_up_pool", &rows, &["date", "code"])
            .await
            .unwrap();
    }

    #[test]
    fn normalize_caps_and_defaults() {
        assert_eq!(normalize_max_dates(0), 120);
        assert_eq!(normalize_max_dates(500), 240);
        assert_eq!(normalize_max_dates(-3), 1);
        assert_eq!(normalize_max_dates(30), 30);
    }

    #[tokio::test]
    async fn read_persisted_result_upsert_and_stale_signature() {
        let _g = VALIDATION_LOCK.lock().await;
        reset_validation_runtime();
        let state = test_state("read").await;
        let missing = validation(&state, 120).await.unwrap();
        assert_eq!(missing["ready"], false);
        assert_eq!(missing["stale"], true);
        assert_eq!(missing["dates"], json!([]));
        assert_eq!(missing["method"]["entry"], "T 收盘");
        assert_eq!(missing["job"]["status"], "idle");

        seed_snapshot(&state, "20260105", "600000").await;
        let sig = validation_data_sig(&state).await.unwrap();
        astore::save_call_auction_validation(
            &state,
            120,
            VALIDATION_VERSION,
            "2026-12-28T10:00:00+08:00",
            &sig,
            &json!({"dates": ["20260105"], "marker": "old"}).to_string(),
        )
        .await
        .unwrap();
        astore::save_call_auction_validation(
            &state,
            120,
            VALIDATION_VERSION,
            "2026-12-28T11:00:00+08:00",
            &sig,
            &json!({"dates": ["20260105"], "marker": "new"}).to_string(),
        )
        .await
        .unwrap();
        let out = validation(&state, 120).await.unwrap();
        assert_eq!(out["ready"], true);
        assert_eq!(out["stale"], false);
        assert_eq!(out["marker"], "new");
        assert_eq!(out["computed_at"], "2026-12-28T11:00:00+08:00");
        assert_eq!(out["job"]["status"], "idle");

        // 旧版本缓存不可用（当前版本 3，旧 v2 缓存自动失效）
        astore::save_call_auction_validation(
            &state,
            120,
            VALIDATION_VERSION - 1,
            "2026-12-28T11:00:00+08:00",
            &sig,
            &json!({"marker": "legacy"}).to_string(),
        )
        .await
        .unwrap();
        let old = validation(&state, 120).await.unwrap();
        assert_eq!(old["ready"], false);
        assert_eq!(old["stale"], true);

        // 恢复当前版本后，同日快照行数变化导致 stale（旧结果仍可读）
        astore::save_call_auction_validation(
            &state,
            120,
            VALIDATION_VERSION,
            "2026-12-28T11:00:00+08:00",
            &sig,
            &json!({"marker": "cached"}).to_string(),
        )
        .await
        .unwrap();
        assert_eq!(validation(&state, 120).await.unwrap()["stale"], false);
        seed_snapshot(&state, "20260105", "000001").await;
        let stale = validation(&state, 120).await.unwrap();
        assert_eq!(stale["ready"], true);
        assert_eq!(stale["stale"], true);
        assert_eq!(stale["marker"], "cached");
        reset_validation_runtime();
    }

    #[tokio::test]
    async fn compute_small_sample_filters_bj_and_reports_progress() {
        let _g = VALIDATION_LOCK.lock().await;
        reset_validation_runtime();
        let state = test_state("compute").await;
        crate::store::save_trade_calendar(
            &state.db,
            &[
                "20260105".to_string(),
                "20260106".to_string(),
                "20260107".to_string(),
            ],
            1,
        )
        .await
        .unwrap();
        seed_limit_up(&state, "20260105", &["600000"]).await;
        seed_snapshot(&state, "20260105", "600000").await;
        seed_snapshot(&state, "20260105", "920001").await;
        seed_snapshot(&state, "20260106", "600000").await;
        let krow = |d: &str, o: f64, h: f64, l: f64, c: f64, v: f64, a: f64| -> RowMap {
            serde_json::from_value(json!({
                "code": "600000", "date": d, "open": o, "high": h,
                "low": l, "close": c, "volume": v, "amount": a
            }))
            .unwrap()
        };
        crate::store::save_daily_kline(
            &state.db,
            &[
                krow("20260105", 10.0, 10.5, 9.9, 10.3, 100.0, 1030.0),
                krow("20260106", 10.4, 10.8, 10.2, 10.6, 120.0, 1272.0),
            ],
        )
        .await
        .unwrap();
        let codes =
            astore::call_auction_codes_for_dates(&state, &["20260105".into(), "20260106".into()])
                .await
                .unwrap();
        assert_eq!(codes, vec!["600000".to_string()]);

        let phases = std::sync::Arc::new(Mutex::new(Vec::<(String, usize, usize)>::new()));
        let ph = phases.clone();
        let cb = move |phase: &str, done: usize, total: usize| {
            ph.lock().unwrap().push((phase.to_string(), done, total));
        };
        let out = compute_validation(&state, 120, Some(&cb)).await.unwrap();
        assert_eq!(out["dates"], json!(["20260105", "20260106"]));
        assert_eq!(out["snapshots_total"], 2);
        let phases = phases.lock().unwrap().clone();
        assert!(phases.contains(&("preparing".to_string(), 0, 2)));
        assert!(phases.contains(&("scoring".to_string(), 1, 2)));
        assert!(phases.contains(&("scoring".to_string(), 2, 2)));

        // 空库直接返回空结果，不调用 progress
        let st2 = test_state("empty").await;
        let called = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let called2 = called.clone();
        let cb2 = move |_: &str, _: usize, _: usize| {
            called2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        };
        let empty = compute_validation(&st2, 120, Some(&cb2)).await.unwrap();
        assert_eq!(empty["dates"], json!([]));
        assert_eq!(empty["samples"], 0);
        assert_eq!(called.load(std::sync::atomic::Ordering::SeqCst), 0);
        reset_validation_runtime();
    }

    #[tokio::test]
    async fn background_job_singleflight_fresh_and_cooldown() {
        let _g = VALIDATION_LOCK.lock().await;
        reset_validation_runtime();
        let state = test_state("job").await;
        seed_limit_up(&state, "20260105", &["600000"]).await;
        seed_snapshot(&state, "20260105", "600000").await;

        let first = start_validation_job(&state, 120, true, "manual")
            .await
            .unwrap();
        assert_eq!(first["started"], true);
        assert_eq!(first["status"], "running");
        assert!(first["task_id"].as_str().unwrap().starts_with("av"));

        // 单飞：已有 running 任务时直接复用
        {
            let mut g = job_cell().lock().unwrap();
            let st = g.as_mut().unwrap();
            st.status = "running".into();
        }
        let dup = start_validation_job(&state, 120, true, "manual")
            .await
            .unwrap();
        assert_eq!(dup["started"], false);
        assert_eq!(dup["task_id"], first["task_id"]);
        assert!(dup["message"]
            .as_str()
            .unwrap()
            .contains("已有历史验证任务在运行"));

        // 等真实后台任务完成
        let mut st = validation_job_state();
        for _ in 0..300 {
            if st["running"] == false && (st["status"] == "done" || st["status"] == "failed") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            st = validation_job_state();
        }
        assert_eq!(st["status"], "done", "{st}");
        assert_eq!(st["progress"], 100);
        assert!(st["computed_at"].is_string());
        let row = astore::get_call_auction_validation(&state, 120)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row["engine_version"], VALIDATION_VERSION);
        assert_eq!(
            row["data_sig"].as_str().unwrap(),
            validation_data_sig(&state).await.unwrap()
        );
        let out = validation(&state, 120).await.unwrap();
        assert_eq!(out["ready"], true);
        assert_eq!(out["stale"], false);
        assert_eq!(out["job"]["status"], "done");

        // 自动触发看到新鲜缓存不启动
        let fresh = schedule_validation_job(&state, 120, "auto", false)
            .await
            .unwrap();
        assert_eq!(fresh["started"], false);
        assert_eq!(fresh["status"], "fresh");

        // 失败冷却：自动触发 cooldown，手动 force 可绕过
        mark_failure();
        let cool = schedule_validation_job(&state, 120, "auto", false)
            .await
            .unwrap();
        assert_eq!(cool["started"], false);
        assert_eq!(cool["status"], "cooldown");
        let forced = start_validation_job(&state, 120, true, "manual")
            .await
            .unwrap();
        assert_eq!(forced["started"], true);
        let mut st2 = validation_job_state();
        for _ in 0..300 {
            if st2["running"] == false && (st2["status"] == "done" || st2["status"] == "failed") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            st2 = validation_job_state();
        }
        assert_eq!(st2["status"], "done", "{st2}");
        assert!(last_failure_elapsed().is_none());
        reset_validation_runtime();
    }
    #[tokio::test]
    async fn recent_limit_up_window_and_empty_pool_match_source() {
        let state = test_state("zt-window").await;
        let (latest, start, codes) = astore::recent_limit_up_codes(&state, 30).await.unwrap();
        assert_eq!(latest, "");
        assert_eq!(start, "");
        assert!(codes.is_empty());

        seed_limit_up(&state, "20260105", &["600000"]).await;
        seed_limit_up(&state, "20251207", &["000001"]).await; // 第 30 天（含）
        seed_limit_up(&state, "20251206", &["000002"]).await; // 第 31 天（不含）
        seed_limit_up(&state, "20260105", &["830799"]).await; // 北交所过滤
        let (latest, start, codes) = astore::recent_limit_up_codes(&state, 30).await.unwrap();
        assert_eq!(latest, "20260105");
        assert_eq!(start, "20251207");
        assert_eq!(codes, vec!["000001".to_string(), "600000".to_string()]);
    }

    #[tokio::test]
    async fn only_recent_limit_up_codes_are_processed() {
        let _g = VALIDATION_LOCK.lock().await;
        reset_validation_runtime();
        let state = test_state("zt-universe").await;
        crate::store::save_trade_calendar(
            &state.db,
            &[
                "20260105".to_string(),
                "20260106".to_string(),
                "20260107".to_string(),
            ],
            1,
        )
        .await
        .unwrap();
        seed_limit_up(&state, "20260105", &["600000"]).await;
        seed_limit_up(&state, "20250602", &["000001"]).await;
        for code in ["600000", "000001"] {
            seed_snapshot(&state, "20260105", code).await;
            seed_snapshot(&state, "20260106", code).await;
        }
        let mut krows: Vec<RowMap> = Vec::new();
        for code in ["600000", "000001"] {
            for d in ["20260105", "20260106", "20260107"] {
                krows.push(
                    serde_json::from_value(json!({
                        "code": code, "date": d, "open": 10.0, "high": 10.5,
                        "low": 9.9, "close": 10.3, "volume": 100.0, "amount": 1030.0
                    }))
                    .unwrap(),
                );
            }
        }
        crate::store::save_daily_kline(&state.db, &krows)
            .await
            .unwrap();
        let out = compute_validation(&state, 120, None).await.unwrap();
        assert_eq!(out["universe"]["latest_limit_up_date"], "20260105");
        assert_eq!(out["universe"]["codes"], 1);
        assert_eq!(
            out["universe"]["rule"],
            "只处理最近 30 个自然日内有涨停的股票"
        );
        assert_eq!(out["snapshots_total"], 4);
        assert_eq!(out["excluded"]["not_recent_zt"], 2);
        reset_validation_runtime();
    }
}
