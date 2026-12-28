//! 涨停跟踪核心引擎（对齐 `app/track/engine.py`）：入池 / 逐日更新 / 入场判定 / 退出判定。
use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate};
use serde_json::{json, Map, Value};

use crate::db::{DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;
use crate::time;

use super::repository as repo;
use super::support::{
    compute_ma, compute_supports, is_doji, is_fib_day, is_staple, lower_shadow_ratio,
    nearest_support, py_round,
};
use super::{get_track_daily, get_track_pool, TrackFilter};

pub const MAX_TRACK_DAYS: i64 = 7;
pub const CATCH_UP_LOOKBACK: i64 = 20;
const VOL_SHRINK: f64 = 0.65;
const AVG_VOL_THRESHOLD: f64 = 0.85;
const MAX_PULL_PCT: f64 = -15.0;
const MIN_AMOUNT: f64 = 2e8;
const BOARD_MAX: i64 = 2;
const TRAILING_STOP_ACTIVATE: f64 = 0.08;
const TAKE_PROFIT_RATIO: f64 = 2.0;
const TRAILING_STOP_STEP: f64 = 0.03;
const REWRAP_MAX_GAP: i64 = 3;

/// Python `a or b` 对数值字段的语义：None 或 0 都回退到 b。
fn nz(v: Option<f64>, fallback: f64) -> f64 {
    match v {
        Some(x) if x.is_finite() && x != 0.0 => x,
        _ => fallback,
    }
}
fn num(row: &RowMap, k: &str) -> f64 {
    row.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}
fn opt_num(row: &RowMap, k: &str) -> Option<f64> {
    row.get(k).and_then(Value::as_f64)
}
fn int(row: &RowMap, k: &str) -> i64 {
    row.get(k).and_then(Value::as_i64).unwrap_or(0)
}
fn str_<'a>(row: &'a RowMap, k: &str) -> &'a str {
    row.get(k).and_then(Value::as_str).unwrap_or("")
}
fn jnum(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}
fn jint(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0)
}
fn jstr<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

pub fn shift_date(date: &str, days: i64) -> String {
    NaiveDate::parse_from_str(date, "%Y%m%d")
        .map(|d| (d + Duration::days(days)).format("%Y%m%d").to_string())
        .unwrap_or_else(|_| date.to_string())
}

fn db_val(v: &Value) -> DbVal {
    DbVal::from_json(v)
}

/// 情绪周期定位（与 `strategy.factors.classify_cycle` 一致）。
pub fn classify_cycle(
    zt: i64,
    dn: i64,
    seal_rate: f64,
    max_height: i64,
    amount_chg: Option<f64>,
) -> &'static str {
    if dn >= 12 || seal_rate < 55.0 || zt < 25 || amount_chg.map(|a| a <= -2000.0).unwrap_or(false)
    {
        return "退潮";
    }
    if zt >= 45 && seal_rate >= 65.0 && dn <= 6 && max_height >= 4 {
        return "主升";
    }
    if zt >= 35 && seal_rate >= 60.0 && dn <= 12 {
        return "发酵";
    }
    "震荡"
}

async fn market_cycle(state: &AppState, date: &str) -> &'static str {
    let Ok(ov) = crate::modules::review::daily_overview(state, date).await else {
        return "震荡";
    };
    let zt = ov.get("zt_count").and_then(Value::as_i64).unwrap_or(0);
    let dn = ov.get("dt_count").and_then(Value::as_i64).unwrap_or(0);
    let seal = ov.get("seal_rate").and_then(Value::as_f64).unwrap_or(0.0);
    let height = ov.get("max_height").and_then(Value::as_i64).unwrap_or(0);
    let chg = ov.get("amount_chg").and_then(Value::as_f64);
    classify_cycle(zt, dn, seal, height, chg)
}

async fn sector_momentum(state: &AppState, industry: &str, date: &str) -> f64 {
    if industry.is_empty() {
        return 0.0;
    }
    let Ok(flows) = crate::modules::fundflow::get_sector_flow(state, date, "industry", "em").await
    else {
        return 0.0;
    };
    for f in flows {
        if str_(&f, "name") == industry {
            let main_net = num(&f, "main_net");
            let main_ratio = num(&f, "main_ratio");
            if main_net > 0.0 && main_ratio > 0.0 {
                return (main_ratio / 10.0).min(1.0);
            }
            return 0.0;
        }
    }
    0.0
}

fn fallback_volume(pool: &RowMap, zt_close: f64) -> Option<f64> {
    let amt = opt_num(pool, "amount").filter(|v| *v > 0.0)?;
    let pct = nz(opt_num(pool, "pct"), 10.0) / 100.0;
    let denom = zt_close / (1.0 + pct);
    if denom > 0.0 {
        Some(amt / denom)
    } else {
        None
    }
}

/// 从涨停池一行 + K 线组装入池行（对齐 `engine.pool_from_limit_up`）。
/// `klines` 为 `[zt_date-10, zt_date]` 升序 K 线。
fn build_pool_row(pool: &RowMap, klines: &[RowMap], date: &str) -> Option<Map<String, Value>> {
    let code = str_(pool, "code");
    let name = pool.get("name").and_then(Value::as_str).unwrap_or("");
    let cons = nz(opt_num(pool, "consecutive"), 1.0);
    let amt = opt_num(pool, "amount");
    if amt.unwrap_or(0.0) < MIN_AMOUNT || cons > (BOARD_MAX + 1) as f64 {
        return None;
    }
    let prev_k = if klines.len() > 1 {
        Some(&klines[klines.len() - 2])
    } else {
        None
    };
    let k = klines.last();
    let zt_close = nz(
        k.and_then(|x| opt_num(x, "close")),
        nz(opt_num(pool, "price"), 0.0),
    );
    if zt_close <= 0.0 {
        return None;
    }
    let zt_open = nz(k.and_then(|x| opt_num(x, "open")), zt_close);
    let zt_low = nz(k.and_then(|x| opt_num(x, "low")), zt_close);
    let (support_close, support_half, support_open, support_low) = compute_supports(
        zt_close,
        zt_open,
        zt_low,
        prev_k.and_then(|x| opt_num(x, "close")),
        prev_k.and_then(|x| opt_num(x, "low")),
    );
    let mut zt_vol = klines.first().and_then(|x| opt_num(x, "volume"));
    if nz(zt_vol, 0.0) == 0.0 {
        zt_vol = fallback_volume(pool, zt_close);
    }
    let getp = |key: &str| -> Value { pool.get(key).cloned().unwrap_or(Value::Null) };
    let mut row = Map::new();
    row.insert("code".into(), Value::from(code));
    row.insert("name".into(), Value::from(name));
    row.insert("zt_date".into(), Value::from(date));
    row.insert("zt_close".into(), json!(zt_close));
    row.insert("zt_open".into(), json!(zt_open));
    row.insert("zt_low".into(), json!(zt_low));
    row.insert(
        "zt_volume".into(),
        zt_vol.map(Value::from).unwrap_or(Value::Null),
    );
    row.insert("zt_amount".into(), getp("amount"));
    row.insert("zt_turnover".into(), getp("turnover"));
    row.insert("zt_consecutive".into(), json!(cons));
    row.insert("zt_first_seal".into(), getp("first_seal"));
    row.insert("zt_break_count".into(), getp("break_count"));
    row.insert("zt_industry".into(), getp("industry"));
    row.insert("support_close".into(), json!(support_close));
    row.insert("support_half".into(), json!(support_half));
    row.insert("support_open".into(), json!(support_open));
    row.insert("support_low".into(), json!(support_low));
    row.insert("status".into(), Value::from("watching"));
    Some(row)
}

/// 手工添加组装行（对齐 `engine.add_manual`：zt_volume 取最后一根 K 线，amount 可回退 K 线）。
fn build_manual_row(
    code: &str,
    zt_date: &str,
    pool: Option<&RowMap>,
    klines: &[RowMap],
) -> Option<Map<String, Value>> {
    let prev_k = if klines.len() > 1 {
        Some(&klines[klines.len() - 2])
    } else {
        None
    };
    let k = klines.last();
    let zt_close = nz(
        k.and_then(|x| opt_num(x, "close")),
        nz(pool.and_then(|x| opt_num(x, "price")), 0.0),
    );
    if zt_close <= 0.0 {
        return None;
    }
    let zt_open = nz(k.and_then(|x| opt_num(x, "open")), zt_close);
    let zt_low = nz(k.and_then(|x| opt_num(x, "low")), zt_close);
    let (support_close, support_half, support_open, support_low) = compute_supports(
        zt_close,
        zt_open,
        zt_low,
        prev_k.and_then(|x| opt_num(x, "close")),
        prev_k.and_then(|x| opt_num(x, "low")),
    );
    let mut zt_vol = k.and_then(|x| opt_num(x, "volume"));
    if nz(zt_vol, 0.0) == 0.0 {
        zt_vol = pool.and_then(|p| fallback_volume(p, zt_close));
    }
    let getp = |key: &str| -> Value {
        pool.and_then(|p| p.get(key))
            .or_else(|| k.and_then(|x| x.get(key)))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let mut row = Map::new();
    row.insert("code".into(), Value::from(code));
    row.insert("name".into(), getp("name"));
    row.insert("zt_date".into(), Value::from(zt_date));
    row.insert("zt_close".into(), json!(zt_close));
    row.insert("zt_open".into(), json!(zt_open));
    row.insert("zt_low".into(), json!(zt_low));
    row.insert(
        "zt_volume".into(),
        zt_vol.map(Value::from).unwrap_or(Value::Null),
    );
    row.insert("zt_amount".into(), getp("amount"));
    row.insert("zt_turnover".into(), getp("turnover"));
    row.insert(
        "zt_consecutive".into(),
        json!(nz(pool.and_then(|p| opt_num(p, "consecutive")), 1.0)),
    );
    row.insert(
        "zt_first_seal".into(),
        pool.and_then(|p| p.get("first_seal"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    row.insert(
        "zt_break_count".into(),
        pool.and_then(|p| p.get("break_count"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    row.insert(
        "zt_industry".into(),
        pool.and_then(|p| p.get("industry"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    row.insert("support_close".into(), json!(support_close));
    row.insert("support_half".into(), json!(support_half));
    row.insert("support_open".into(), json!(support_open));
    row.insert("support_low".into(), json!(support_low));
    row.insert("status".into(), Value::from("watching"));
    Some(row)
}

/// 从指定交易日涨停池入池（对齐 `engine.pool_from_limit_up`）。
pub async fn pool_from_limit_up(state: &AppState, date: &str) -> AppResult<i64> {
    let rows = store::get_pool(&state.db, "limit_up", date, date).await?;
    let mut added = 0i64;
    for r in &rows {
        let code = str_(r, "code");
        if code.starts_with("688") || crate::codes::is_bj_code(code) {
            continue;
        }
        let name = r.get("name").and_then(Value::as_str).unwrap_or("");
        if name.contains("ST") || name.contains('退') {
            continue;
        }
        if nz(opt_num(r, "amount"), 0.0) < MIN_AMOUNT {
            continue;
        }
        if repo::get_track_by_code_zt(state, code, date)
            .await?
            .is_some()
        {
            continue;
        }
        let klines = store::get_kline_adjust(
            &state.db,
            code,
            &shift_date(date, -10),
            date,
            "qfq",
            Some(date),
        )
        .await?;
        let Some(row) = build_pool_row(r, &klines, date) else {
            continue;
        };
        if repo::add_track_pool(state, &row).await?.is_some() {
            added += 1;
        }
    }
    Ok(added)
}

/// 补跑入池：发现 `limit_up_pool` 有、但 `track_pool` 从未入池的交易日。
pub async fn catch_up_pool(
    state: &AppState,
    start: Option<&str>,
    end: Option<&str>,
    lookback: i64,
) -> AppResult<Value> {
    let mut all_dates = store::trading_dates(&state.db).await?;
    if let Some(end) = end {
        all_dates.retain(|d| d.as_str() <= end);
    }
    if let Some(start) = start {
        all_dates.retain(|d| d.as_str() >= start);
    } else if lookback > 0 {
        let n = all_dates.len().saturating_sub(lookback as usize);
        all_dates = all_dates[n..].to_vec();
    }
    if all_dates.is_empty() {
        return Ok(json!({"scanned": 0, "missing": [], "added": 0}));
    }
    let admitted: HashSet<String> = repo::distinct_track_zt_dates(state)
        .await?
        .into_iter()
        .collect();
    let gaps: Vec<String> = all_dates
        .iter()
        .filter(|d| !admitted.contains(d.as_str()))
        .cloned()
        .collect();
    let mut added = 0i64;
    let mut filled: Vec<String> = Vec::new();
    let mut empty: Vec<String> = Vec::new();
    for d in &gaps {
        let n = match pool_from_limit_up(state, d).await {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!("track: 补跑入池 {d} 失败: {}", e.message());
                continue;
            }
        };
        added += n;
        if n > 0 {
            filled.push(d.clone());
        } else {
            empty.push(d.clone());
        }
    }
    const CAP: usize = 20;
    Ok(json!({
        "scanned": all_dates.len(),
        "filled": filled.iter().take(CAP).cloned().collect::<Vec<_>>(),
        "filled_total": filled.len(),
        "empty": empty.iter().take(CAP).cloned().collect::<Vec<_>>(),
        "empty_total": empty.len(),
        "added": added,
        "missing": gaps.iter().take(CAP).cloned().collect::<Vec<_>>(),
        "missing_total": gaps.len(),
    }))
}

/// 手工添加单只票（对齐 `engine.add_manual`）。
pub async fn add_manual(state: &AppState, code: &str, zt_date: &str) -> AppResult<Option<i64>> {
    if crate::codes::is_bj_code(code) {
        return Ok(None);
    }
    if repo::get_track_by_code_zt(state, code, zt_date)
        .await?
        .is_some()
    {
        return Ok(None);
    }
    let pool_rows = store::get_pool(&state.db, "limit_up", zt_date, zt_date).await?;
    let pool_info = pool_rows.iter().find(|r| str_(r, "code") == code);
    let klines = store::get_kline_adjust(
        &state.db,
        code,
        &shift_date(zt_date, -10),
        zt_date,
        "qfq",
        Some(zt_date),
    )
    .await?;
    let Some(row) = build_manual_row(code, zt_date, pool_info, &klines) else {
        return Ok(None);
    };
    repo::add_track_pool(state, &row).await
}

fn parse_meta(raw: Option<&str>) -> Map<String, Value> {
    raw.and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn meta_json(meta: &Map<String, Value>) -> String {
    Value::Object(meta.clone()).to_string()
}

fn updates_from_kv(kv: Vec<(&'static str, DbVal)>) -> Vec<(String, DbVal)> {
    kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

async fn refresh_entered(state: &AppState, track: &RowMap) -> AppResult<Value> {
    let tid = int(track, "id");
    let code = str_(track, "code");
    let mut meta = parse_meta(track.get("meta_json").and_then(Value::as_str));
    let entry_price = nz(
        meta.get("entered_price").and_then(Value::as_f64),
        nz(opt_num(track, "entry_price"), 0.0),
    );
    let entry_stop = nz(
        meta.get("entered_stop").and_then(Value::as_f64),
        num(track, "entry_stop"),
    );
    if entry_price <= 0.0 {
        return Ok(json!({"updated": false}));
    }
    let entered_at = meta.get("entered_at").and_then(Value::as_str).unwrap_or("");
    let entered_date: String = if entered_at.is_empty() {
        String::new()
    } else {
        entered_at
            .chars()
            .take(10)
            .collect::<String>()
            .replace('-', "")
    };
    let zt_date = str_(track, "zt_date");
    let anchor = if !zt_date.is_empty() {
        zt_date.to_string()
    } else if !entered_date.is_empty() {
        entered_date.clone()
    } else {
        String::new()
    };
    let anchor_ref = anchor.as_str();
    let mut klines = store::get_kline_adjust(
        &state.db,
        code,
        "19000101",
        "21000101",
        "qfq",
        if anchor.is_empty() {
            None
        } else {
            Some(anchor.as_str())
        },
    )
    .await?;
    if klines.is_empty() {
        return Ok(json!({"updated": false}));
    }
    klines.sort_by(|a, b| str_(a, "date").cmp(str_(b, "date")));
    let anchor_f = if anchor.is_empty() {
        1.0
    } else {
        store::adj_factor_on(&state.db, code, anchor_ref).await?
    };
    let today = time::today_ymd();
    let mut peak = nz(meta.get("peak_price").and_then(Value::as_f64), entry_price);
    let mut trailing_active = meta
        .get("trailing_active")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    for k in &klines {
        let d = str_(k, "date");
        if !entered_date.is_empty() && d <= entered_date.as_str() {
            continue;
        }
        if d > today.as_str() {
            break;
        }
        let c = num(k, "close");
        let h = num(k, "high");
        let lo = num(k, "low");
        if h > peak {
            peak = h;
        }
        if (peak / entry_price - 1.0) >= TRAILING_STOP_ACTIVATE {
            trailing_active = true;
        }
        if lo <= entry_stop {
            meta.insert("exit_price".into(), json!(entry_stop));
            meta.insert(
                "exit_raw".into(),
                qfq_to_raw(anchor_f, Some(k), entry_stop)
                    .map(Value::from)
                    .unwrap_or(Value::Null),
            );
            meta.insert("exit_type".into(), Value::from("stop_loss"));
            repo::update_track_pool(
                state,
                tid,
                &updates_from_kv(vec![
                    ("status", DbVal::text("exited")),
                    ("exit_reason", DbVal::text("stop_loss")),
                    ("exit_date", DbVal::text(d)),
                    ("meta_json", DbVal::text(meta_json(&meta))),
                ]),
            )
            .await?;
            return Ok(json!({"updated": true}));
        }
        let risk = entry_price - entry_stop;
        let target = entry_price + risk * TAKE_PROFIT_RATIO;
        if h >= target {
            meta.insert("exit_price".into(), json!(target));
            meta.insert(
                "exit_raw".into(),
                qfq_to_raw(anchor_f, Some(k), target)
                    .map(Value::from)
                    .unwrap_or(Value::Null),
            );
            meta.insert("exit_type".into(), Value::from("take_profit"));
            repo::update_track_pool(
                state,
                tid,
                &updates_from_kv(vec![
                    ("status", DbVal::text("exited")),
                    ("exit_reason", DbVal::text("take_profit")),
                    ("exit_date", DbVal::text(d)),
                    ("meta_json", DbVal::text(meta_json(&meta))),
                ]),
            )
            .await?;
            return Ok(json!({"updated": true}));
        }
        if trailing_active {
            let trailing_stop = peak * (1.0 - TRAILING_STOP_STEP);
            if c < trailing_stop {
                meta.insert("exit_price".into(), json!(py_round(c, 3)));
                let raw_close = opt_num(k, "raw_close").filter(|v| *v != 0.0);
                let exit_raw = raw_close.or_else(|| qfq_to_raw(anchor_f, Some(k), c));
                meta.insert(
                    "exit_raw".into(),
                    exit_raw.map(Value::from).unwrap_or(Value::Null),
                );
                meta.insert("exit_type".into(), Value::from("trailing_stop"));
                repo::update_track_pool(
                    state,
                    tid,
                    &updates_from_kv(vec![
                        ("status", DbVal::text("exited")),
                        ("exit_reason", DbVal::text("trailing_stop")),
                        ("exit_date", DbVal::text(d)),
                        ("meta_json", DbVal::text(meta_json(&meta))),
                    ]),
                )
                .await?;
                return Ok(json!({"updated": true}));
            }
        }
    }
    meta.insert("peak_price".into(), json!(py_round(peak, 3)));
    meta.insert("trailing_active".into(), Value::from(trailing_active));
    repo::update_track_pool(
        state,
        tid,
        &updates_from_kv(vec![("meta_json", DbVal::text(meta_json(&meta)))]),
    )
    .await?;
    Ok(json!({"updated": true}))
}

fn check_distribution(daily_rows: &[Value]) -> bool {
    if daily_rows.len() < 3 {
        return false;
    }
    daily_rows[daily_rows.len() - 3..]
        .iter()
        .all(|r| jnum(r, "vol_ratio") >= 1.0 && jnum(r, "pull_pct") < 0.0)
}

fn check_shrink_sequence(daily_rows: &[Value], lookback: usize) -> bool {
    if daily_rows.len() < lookback {
        return false;
    }
    daily_rows[daily_rows.len() - lookback..]
        .iter()
        .all(|r| jnum(r, "vol_ratio") <= VOL_SHRINK + 0.1)
}

fn check_staple_sequence(daily_rows: &[Value], lookback: usize) -> bool {
    if daily_rows.len() < lookback {
        return false;
    }
    let cnt = daily_rows[daily_rows.len() - lookback..]
        .iter()
        .filter(|r| jint(r, "is_staple") != 0)
        .count();
    cnt >= lookback - 1
}

fn entry_shrink_staple(daily_rows: &[Value], track: &RowMap, sector_mom: f64) -> Option<Value> {
    let last = daily_rows.last()?;
    let day_idx = jint(last, "day_index");
    if !(2..=8).contains(&day_idx) || jnum(last, "vol_ratio") > VOL_SHRINK {
        return None;
    }
    let avg_vr = nz(
        opt_num(track, "avg_vol_ratio"),
        nz(jnum(last, "vol_ratio").into(), 1.0),
    );
    if avg_vr > AVG_VOL_THRESHOLD {
        return None;
    }
    let above = jstr(last, "above_support");
    if above == "broken" || above == "low" || jint(last, "is_staple") == 0 {
        return None;
    }
    if !check_shrink_sequence(daily_rows, 2) {
        return None;
    }
    let mut score = 50.0;
    let shrink = (VOL_SHRINK - jnum(last, "vol_ratio")).max(0.0);
    score += (py_round(shrink * 60.0, 0) as i64).min(18) as f64;
    let pull = jnum(last, "pull_pct").abs();
    if (3.0..=8.0).contains(&pull) {
        score += 10.0;
    } else if (1.0..3.0).contains(&pull) {
        score += 5.0;
    }
    let shadow = jnum(last, "lower_shadow");
    if shadow >= 0.4 {
        score += 15.0;
    } else if shadow >= 0.2 {
        score += 8.0;
    }
    let bc = nz(opt_num(track, "zt_break_count"), 0.0) as i64;
    if bc == 0 {
        score += 8.0;
    } else if bc == 1 {
        score += 4.0;
    }
    if check_shrink_sequence(daily_rows, 3) {
        score += 6.0;
    }
    if check_staple_sequence(daily_rows, 2) {
        score += 5.0;
    }
    score += py_round(sector_mom * 8.0, 1);
    Some(json!({
        "signal": "缩量回踩企稳",
        "score": py_round(score.min(100.0), 0) as i64,
        "price": jnum(last, "close"),
        "stop": track.get("support_low").cloned().unwrap_or_else(|| last.get("low").cloned().unwrap_or(Value::Null)),
        "confirm": "次日不破今日最低价可入场",
    }))
}

fn entry_reversal_ma5(
    daily_rows: &[Value],
    track: &RowMap,
    ma5_map: &HashMap<String, Option<f64>>,
    sector_mom: f64,
) -> Option<Value> {
    if daily_rows.len() < 3 {
        return None;
    }
    let last = daily_rows.last()?;
    let prev = &daily_rows[daily_rows.len() - 2];
    if jint(last, "above_ma5") == 0 {
        return None;
    }
    if daily_rows[..daily_rows.len() - 1]
        .iter()
        .all(|r| jint(r, "above_ma5") != 0)
    {
        return None;
    }
    if jnum(last, "close") < num(track, "support_open") {
        return None;
    }
    let vr = jnum(last, "vol_ratio");
    let prev_vr = jnum(prev, "vol_ratio");
    if prev_vr > 0.0 {
        let ratio = vr / prev_vr;
        if ratio < 0.5 || ratio > 1.5 {
            return None;
        }
    }
    if jint(&daily_rows[daily_rows.len() - 2], "above_ma5") != 0 {
        return None;
    }
    let mut score = 55.0;
    let ma5_val = ma5_map.get(jstr(last, "date")).copied().flatten();
    if let Some(m) = ma5_val.filter(|x| *x > 0.0) {
        if jnum(last, "close") > m * 1.01 {
            score += 8.0;
        }
    }
    if (0.7..=1.3).contains(&(if prev_vr > 0.0 { vr / prev_vr } else { 1.0 })) {
        score += 7.0;
    }
    if jnum(last, "lower_shadow") >= 0.3 {
        score += 5.0;
    }
    score += py_round(sector_mom * 8.0, 1);
    let mut stop = nz(opt_num(track, "support_open"), jnum(last, "low"));
    if let Some(m) = ma5_val.filter(|x| *x > 0.0 && *x < stop) {
        stop = m;
    }
    Some(json!({
        "signal": "回马枪站上5日线",
        "score": py_round(score.min(100.0), 0) as i64,
        "price": jnum(last, "close"),
        "stop": py_round(stop, 3),
        "confirm": "站上5日线+量能温和放大，次日确认可入场",
    }))
}

fn entry_fib_window(daily_rows: &[Value], sector_mom: f64) -> Option<Value> {
    let last = daily_rows.last()?;
    if jint(last, "is_fib_window") == 0 || jint(last, "is_staple") == 0 {
        return None;
    }
    let pull = jnum(last, "pull_pct");
    if pull > -3.0 || pull < -12.0 || jnum(last, "vol_ratio") > 0.5 {
        return None;
    }
    let day_idx = jint(last, "day_index");
    let bonus = match day_idx {
        3 => 5.0,
        5 => 8.0,
        8 => 12.0,
        13 => 6.0,
        _ => 0.0,
    };
    let mut score = 48.0 + bonus;
    if jnum(last, "lower_shadow") >= 0.3 {
        score += 10.0;
    } else if jint(last, "is_doji") != 0 {
        score += 8.0;
    }
    if check_staple_sequence(daily_rows, 2) {
        score += 5.0;
    }
    score += py_round(sector_mom * 6.0, 1);
    Some(json!({
        "signal": format!("斐波那契{day_idx}天窗口"),
        "score": py_round(score.min(100.0), 0) as i64,
        "price": jnum(last, "close"),
        "stop": jnum(last, "low"),
        "confirm": format!("变盘窗口{day_idx}日+企稳信号，次日确认可入场"),
    }))
}

fn entry_break_rewrap(daily_rows: &[Value], track: &RowMap, sector_mom: f64) -> Option<Value> {
    if daily_rows.len() < 3 {
        return None;
    }
    let zt_close = num(track, "zt_close");
    if zt_close <= 0.0 {
        return None;
    }
    let break_idx = daily_rows.iter().position(|r| {
        if jint(r, "day_index") <= 2 {
            let chg = (jnum(r, "close") / zt_close - 1.0) * 100.0;
            chg < 9.5 && jnum(r, "vol_ratio") > 0.8
        } else {
            false
        }
    })?;
    let break_row = &daily_rows[break_idx];
    let last = daily_rows.last()?;
    if jint(last, "day_index") - jint(break_row, "day_index") > REWRAP_MAX_GAP {
        return None;
    }
    if jnum(last, "close") < jnum(break_row, "close") * 0.99 || jnum(last, "vol_ratio") <= 0.6 {
        return None;
    }
    let rewrap_pct = (jnum(last, "close") / jnum(break_row, "close") - 1.0) * 100.0;
    let mut score = 60.0;
    score += (py_round(rewrap_pct * 3.0, 0) as i64).clamp(0, 15) as f64;
    score += py_round(sector_mom * 8.0, 1);
    Some(json!({
        "signal": "断板反包",
        "score": py_round(score.min(100.0), 0) as i64,
        "price": jnum(last, "close"),
        "stop": jnum(break_row, "low"),
        "confirm": "断板后放量反包，次日确认可入场",
    }))
}

fn detect_entry(
    daily_rows: &[Value],
    track: &RowMap,
    ma5_map: &HashMap<String, Option<f64>>,
    env: &str,
    sector_mom: f64,
) -> Option<Value> {
    let mut candidates: Vec<Value> = Vec::new();
    if env == "主升" || env == "发酵" {
        if let Some(s) = entry_shrink_staple(daily_rows, track, sector_mom) {
            candidates.push(s);
        }
        if let Some(s) = entry_reversal_ma5(daily_rows, track, ma5_map, sector_mom) {
            candidates.push(s);
        }
    }
    if let Some(s) = entry_fib_window(daily_rows, sector_mom) {
        candidates.push(s);
    }
    if env != "退潮" {
        if let Some(s) = entry_break_rewrap(daily_rows, track, sector_mom) {
            candidates.push(s);
        }
    }
    candidates.sort_by(|a, b| jnum(b, "score").total_cmp(&jnum(a, "score")));
    candidates.into_iter().next()
}

fn qfq_to_raw(anchor_f: f64, krow: Option<&RowMap>, level: f64) -> Option<f64> {
    let factor = krow
        .and_then(|k| opt_num(k, "factor"))
        .filter(|v| *v != 0.0)
        .unwrap_or(1.0);
    if anchor_f == 0.0 || factor <= 0.0 {
        return Some(py_round(level, 2));
    }
    Some(py_round(level * anchor_f / factor, 2))
}

async fn refresh_one(
    state: &AppState,
    track: &RowMap,
    dates_after: &[String],
    today: &str,
) -> AppResult<Value> {
    let tid = int(track, "id");
    let code = str_(track, "code");
    let zt_close = num(track, "zt_close");
    let zt_volume = nz(opt_num(track, "zt_volume"), 1.0);
    let support_close = num(track, "support_close");
    let support_half = num(track, "support_half");
    let support_open = num(track, "support_open");
    let support_low = num(track, "support_low");

    let zt_date_anchor = str_(track, "zt_date").to_string();
    let klines_all = store::get_kline_adjust(
        &state.db,
        code,
        &zt_date_anchor,
        "21000101",
        "qfq",
        Some(&zt_date_anchor),
    )
    .await?;
    if klines_all.is_empty() {
        return Ok(json!({"updated": false}));
    }
    let klines_by_date: HashMap<&str, &RowMap> =
        klines_all.iter().map(|k| (str_(k, "date"), k)).collect();
    let mut closes_series: Vec<f64> = Vec::new();
    let mut valid_dates: Vec<String> = Vec::new();
    for k in &klines_all {
        if let Some(c) = opt_num(k, "close").filter(|v| *v != 0.0) {
            closes_series.push(c);
            valid_dates.push(str_(k, "date").to_string());
        }
    }
    let ma5_list = compute_ma(&closes_series, 5);
    let ma10_list = compute_ma(&closes_series, 10);
    let mut date_to_ma5: HashMap<String, Option<f64>> = HashMap::new();
    let mut date_to_ma10: HashMap<String, Option<f64>> = HashMap::new();
    for (i, d) in valid_dates.iter().enumerate() {
        date_to_ma5.insert(d.clone(), ma5_list[i]);
        date_to_ma10.insert(d.clone(), ma10_list[i]);
    }

    let existing_daily = get_track_daily(state, tid).await?;
    let existing_dates: HashSet<String> = existing_daily
        .iter()
        .filter_map(|d| d.get("date").and_then(Value::as_str).map(str::to_string))
        .collect();

    let mut daily_rows: Vec<Value> = Vec::new();
    let mut prev_close = zt_close;
    let mut vol_sum = 0.0;
    let mut vol_count = 0i64;

    for (idx, d) in dates_after.iter().enumerate() {
        let day_idx = idx as i64 + 1;
        if d.as_str() > today {
            break;
        }
        let Some(k) = klines_by_date.get(d.as_str()) else {
            continue;
        };
        let c = num(k, "close");
        let o = num(k, "open");
        let h = num(k, "high");
        let lo = num(k, "low");
        let v = num(k, "volume");
        let amt = num(k, "amount");
        let to = num(k, "turnover");
        let pull_pct = if zt_close != 0.0 {
            py_round((c / zt_close - 1.0) * 100.0, 2)
        } else {
            0.0
        };
        let vol_ratio = if zt_volume != 0.0 {
            py_round(v / zt_volume, 3)
        } else {
            0.0
        };
        vol_sum += v;
        vol_count += 1;
        let above_sup = nearest_support(c, support_close, support_half, support_open, support_low);
        let shadow = lower_shadow_ratio(o, c, h, lo);
        let doji = if is_doji(o, c, h, lo) { 1 } else { 0 };
        let staple = if is_staple(c, Some(prev_close), o, h, lo) {
            1
        } else {
            0
        };
        let ma5 = date_to_ma5.get(d).copied().flatten();
        let ma10_val = date_to_ma10.get(d).copied().flatten();
        let above_ma5 = if ma5.map(|m| c >= m).unwrap_or(false) {
            1
        } else {
            0
        };
        let above_ma10 = if ma10_val.map(|m| c >= m).unwrap_or(false) {
            1
        } else {
            0
        };
        let fib = if is_fib_day(day_idx) { 1 } else { 0 };

        daily_rows.push(json!({
            "track_id": tid, "date": d, "day_index": day_idx,
            "open": o, "high": h, "low": lo, "close": c,
            "volume": v, "amount": amt, "turnover": to,
            "pull_pct": pull_pct, "vol_ratio": vol_ratio,
            "above_support": above_sup, "lower_shadow": shadow,
            "is_doji": doji, "is_staple": staple,
            "above_ma5": above_ma5, "above_ma10": above_ma10,
            "is_fib_window": fib,
        }));
        prev_close = c;
    }
    if daily_rows.is_empty() {
        return Ok(json!({"updated": false}));
    }
    let new_rows: Vec<RowMap> = daily_rows
        .iter()
        .filter(|r| !existing_dates.contains(jstr(r, "date")))
        .filter_map(|r| r.as_object().cloned())
        .collect();
    if !new_rows.is_empty() {
        repo::save_track_daily(state, &new_rows).await?;
    }

    let last = daily_rows.last().unwrap();
    let latest_date = jstr(last, "date");
    let latest_close = jnum(last, "close");
    let days_since_zt = jint(last, "day_index");
    let pull_pct = jnum(last, "pull_pct");
    let vol_ratio = jnum(last, "vol_ratio");
    let avg_vol_ratio_val = if zt_volume != 0.0 && vol_count > 0 {
        vol_sum / vol_count as f64 / zt_volume
    } else {
        0.0
    };
    let support_level = jstr(last, "above_support");
    let mut fields: Vec<(String, DbVal)> = updates_from_kv(vec![
        ("latest_date", DbVal::text(latest_date)),
        ("latest_close", DbVal::real(latest_close)),
        (
            "latest_raw",
            klines_by_date
                .get(latest_date)
                .and_then(|k| opt_num(k, "raw_close"))
                .map(DbVal::real)
                .unwrap_or(DbVal::Null),
        ),
        ("days_since_zt", DbVal::int(days_since_zt)),
        ("pull_pct", DbVal::real(pull_pct)),
        ("vol_ratio", DbVal::real(vol_ratio)),
        ("avg_vol_ratio", DbVal::real(py_round(avg_vol_ratio_val, 3))),
        ("support_level", DbVal::text(support_level)),
    ]);

    if str_(track, "status") == "watching" && days_since_zt >= 2 && latest_close < zt_close {
        fields.push(("status".into(), DbVal::text("pulling_back")));
    }
    let set_exit = |status: &str, reason: &str| -> Vec<(String, DbVal)> {
        let mut f = fields.clone();
        f.push(("status".into(), DbVal::text(status)));
        f.push(("exit_reason".into(), DbVal::text(reason)));
        f.push(("exit_date".into(), DbVal::text(latest_date)));
        f
    };
    if days_since_zt > MAX_TRACK_DAYS {
        let f = set_exit("expired", "max_days");
        repo::update_track_pool(state, tid, &f).await?;
        return Ok(json!({"updated": true, "ready": false}));
    }
    if support_level == "broken" {
        let f = set_exit("exited", "broken_support");
        repo::update_track_pool(state, tid, &f).await?;
        return Ok(json!({"updated": true, "ready": false}));
    }
    if pull_pct < MAX_PULL_PCT {
        let f = set_exit("exited", "too_deep");
        repo::update_track_pool(state, tid, &f).await?;
        return Ok(json!({"updated": true, "ready": false}));
    }
    if check_distribution(&daily_rows) {
        let f = set_exit("exited", "distribution");
        repo::update_track_pool(state, tid, &f).await?;
        return Ok(json!({"updated": true, "ready": false}));
    }

    let env = market_cycle(state, latest_date).await;
    let sector_mom = sector_momentum(state, str_(track, "zt_industry"), latest_date).await;
    let signal = detect_entry(&daily_rows, track, &date_to_ma5, env, sector_mom);
    let mut became_ready = false;
    let status = str_(track, "status");
    let anchor_f = crate::store::adj_factor_on(&state.db, code, &zt_date_anchor)
        .await
        .unwrap_or(1.0);
    let last_k = klines_by_date.get(latest_date).copied();
    match status {
        "watching" | "pulling_back" => {
            if let Some(s) = signal {
                fields.extend(updates_from_kv(vec![
                    ("status", DbVal::text("ready")),
                    ("entry_signal", db_val(&s["signal"])),
                    ("entry_score", db_val(&s["score"])),
                    ("entry_price", db_val(&s["price"])),
                    ("entry_stop", db_val(&s["stop"])),
                    ("entry_confirm", db_val(&s["confirm"])),
                    (
                        "entry_raw",
                        qfq_to_raw(anchor_f, last_k, jnum(&s, "price"))
                            .map(DbVal::real)
                            .unwrap_or(DbVal::Null),
                    ),
                    (
                        "entry_stop_raw",
                        qfq_to_raw(anchor_f, last_k, jnum(&s, "stop"))
                            .map(DbVal::real)
                            .unwrap_or(DbVal::Null),
                    ),
                ]));
                became_ready = true;
            }
        }
        "ready" => {
            if let Some(s) = signal {
                fields.extend(updates_from_kv(vec![
                    ("entry_signal", db_val(&s["signal"])),
                    ("entry_score", db_val(&s["score"])),
                    ("entry_price", db_val(&s["price"])),
                    ("entry_stop", db_val(&s["stop"])),
                    ("entry_confirm", db_val(&s["confirm"])),
                    (
                        "entry_raw",
                        qfq_to_raw(anchor_f, last_k, jnum(&s, "price"))
                            .map(DbVal::real)
                            .unwrap_or(DbVal::Null),
                    ),
                    (
                        "entry_stop_raw",
                        qfq_to_raw(anchor_f, last_k, jnum(&s, "stop"))
                            .map(DbVal::real)
                            .unwrap_or(DbVal::Null),
                    ),
                ]));
            } else {
                fields.extend(updates_from_kv(vec![
                    ("status", DbVal::text("pulling_back")),
                    ("entry_signal", DbVal::Null),
                    ("entry_score", DbVal::Null),
                    ("entry_price", DbVal::Null),
                    ("entry_stop", DbVal::Null),
                    ("entry_raw", DbVal::Null),
                    ("entry_stop_raw", DbVal::Null),
                    ("entry_confirm", DbVal::Null),
                ]));
            }
        }
        _ => {}
    }
    repo::update_track_pool(state, tid, &fields).await?;
    Ok(json!({"updated": true, "ready": became_ready}))
}

/// 先补入池、再做状态流转（对齐 `engine.refresh_all`）。
pub async fn refresh_all(state: &AppState, lookback: i64) -> AppResult<Value> {
    let catch = catch_up_pool(state, None, None, lookback).await?;
    let tracks = get_track_pool(state, &TrackFilter::default()).await?;
    let active: Vec<&RowMap> = tracks
        .iter()
        .filter(|t| {
            matches!(
                str_(t, "status"),
                "watching" | "pulling_back" | "ready" | "entered"
            ) && !crate::codes::is_bj_code(str_(t, "code"))
        })
        .collect();
    if active.is_empty() {
        return Ok(json!({"updated": 0, "ready": 0, "catch_up": catch}));
    }
    let dates_after = store::trading_dates(&state.db).await?;
    let today = time::today_ymd();
    let mut updated = 0i64;
    let mut ready_count = 0i64;
    for t in active {
        let result = if str_(t, "status") == "entered" {
            refresh_entered(state, t).await?
        } else {
            let zt_date = str_(t, "zt_date");
            let after: Vec<String> = dates_after
                .iter()
                .filter(|d| d.as_str() > zt_date)
                .cloned()
                .collect();
            refresh_one(state, t, &after, &today).await?
        };
        if result
            .get("updated")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            updated += 1;
        }
        if result
            .get("ready")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            ready_count += 1;
        }
    }
    Ok(json!({"updated": updated, "ready": ready_count, "catch_up": catch}))
}

/// 提交后台刷新任务，立即返回 task_id（对齐 `routers.track.refresh`）。
pub fn submit_refresh(state: &AppState, lookback: i64) -> crate::error::AppResult<String> {
    let state = state.clone();
    let tasks = state.tasks.clone();
    tasks.submit(move || async move { refresh_all(&state, lookback).await })
}

/// 提交后台补跑入池任务（对齐 `routers.track.catch_up`）。
pub fn submit_catch_up(
    state: &AppState,
    start: Option<String>,
    end: Option<String>,
    lookback: i64,
) -> crate::error::AppResult<String> {
    let state = state.clone();
    let tasks = state.tasks.clone();
    tasks.submit(move || async move {
        catch_up_pool(&state, start.as_deref(), end.as_deref(), lookback).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_classification_matches_oracle() {
        assert_eq!(classify_cycle(30, 3, 70.0, 3, None), "震荡");
        assert_eq!(classify_cycle(50, 2, 70.0, 5, None), "主升");
        assert_eq!(classify_cycle(36, 5, 61.0, 2, None), "发酵");
        assert_eq!(classify_cycle(20, 0, 80.0, 2, None), "退潮");
        assert_eq!(classify_cycle(40, 3, 70.0, 3, Some(-2500.0)), "退潮");
    }

    #[test]
    fn shift_date_handles_invalid() {
        assert_eq!(shift_date("20261231", 1), "20270101");
        assert_eq!(shift_date("bad", -10), "bad");
    }
}
