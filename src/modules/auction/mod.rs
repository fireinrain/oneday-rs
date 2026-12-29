//! 集合竞价：当日快照采集、环比/量比、AQS v2 评分、历史验证（对齐 `app/auction.py`）。
pub mod aqs;
pub mod snapshot;
pub mod store;
pub mod upstream;
pub mod validation;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::extract::ApiQuery;
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;

use self::aqs::{coverage, filter_kept, fv, is_complete, value_f};
use self::store as astore;

pub const QUOTE_HM: (&str, &str) = ("0925", "0929");
pub const KEEP_DAYS: i64 = 120;
pub const MIN_COVERAGE: f64 = 0.97;
const RETRY_SEC: i64 = 30;
const MAX_ATTEMPTS: i64 = 4;
const META_RETRY: &str = "auction:retry:";
const META_ATTEMPTS: &str = "auction:attempts:";
const META_QUALITY: &str = "auction:quality:";
pub const DAY_KEY: &str = "auction:day:";
pub const DAY_TTL: u64 = 23 * 3600 + 30 * 60;

pub const SORT_KEYS: [&str; 38] = [
    "code",
    "name",
    "price",
    "gap_pct",
    "vol",
    "amount",
    "amount_mv_pct",
    "amount_ffmv_pct",
    "turnover",
    "volume_ratio",
    "vol_chg_pct",
    "amount_chg_pct",
    "gap_chg_pp",
    "vol_vs5",
    "vol_vs5_n",
    "vol_vs5_shrunk",
    "aqs_score",
    "aqs_pct",
    "aqs_rank",
    "aqs_decile",
    "gap_norm_pct",
    "ret_1d",
    "ret_3d",
    "ret_5d",
    "ret_10d",
    "ret_20d",
    "close_vs_ma5",
    "dist_20d_high",
    "excess_ret_5d",
    "limit_up_streak",
    "volatility_10d",
    "volatility_20d",
    "board_gap_pct",
    "industry_gap_pct",
    "prev_gap_pct",
    "prev_vol",
    "prev_amount",
    "industry",
];

static FFS_CACHE: OnceLock<Mutex<(String, HashMap<String, f64>)>> = OnceLock::new();

fn ffs_cache() -> &'static Mutex<(String, HashMap<String, f64>)> {
    FFS_CACHE.get_or_init(|| Mutex::new((String::new(), HashMap::new())))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/auction/snapshot", get(snapshot_route))
        .route("/api/auction/dates", get(dates_route))
        .route("/api/auction/history", get(history_route))
        .route("/api/auction/validation", get(validation_route))
        .route("/api/auction/validation/job", get(validation_job_route))
        .route(
            "/api/auction/validation/recompute",
            post(validation_recompute_route),
        )
        .route("/api/auction/capture", post(capture_route))
}

#[derive(Debug, Deserialize, Default)]
struct SnapshotQuery {
    #[serde(default)]
    date: String,
    #[serde(default = "gap_default")]
    sort: String,
    #[serde(default = "limit_default")]
    limit: String,
    #[serde(default = "desc_default")]
    order: String,
    #[serde(default)]
    detail: Option<String>,
}
fn gap_default() -> String {
    "gap_pct".into()
}
fn limit_default() -> String {
    300.to_string()
}
fn desc_default() -> String {
    "desc".into()
}

#[derive(Debug, Deserialize, Default)]
struct HistoryQuery {
    #[serde(default = "limit_default")]
    limit: String,
}
#[derive(Debug, Deserialize, Default)]
struct ValidationQuery {
    #[serde(default = "max_dates_default")]
    max_dates: String,
}
fn max_dates_default() -> String {
    120.to_string()
}
#[derive(Debug, Deserialize, Default)]
struct CaptureQuery {
    #[serde(default)]
    date: String,
    #[serde(default)]
    force: Option<String>,
}

async fn snapshot_route(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<SnapshotQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    let limit = crate::extract::pydantic_int("limit", &q.limit)?;
    let detail = crate::extract::pydantic_bool_opt("detail", q.detail.as_deref())?.unwrap_or(false);
    let kwargs =
        json!({"date": q.date, "sort": q.sort, "limit": limit, "order": q.order, "detail": detail});
    crate::modules::common::cached_ok(&state, "api:auction", "snapshot", kwargs, 60, || async {
        snapshot::snapshot(&state, &q.date, &q.sort, limit, &q.order, detail).await
    })
    .await
}

async fn dates_route(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    crate::modules::common::cached_ok(&state, "api:auction", "dates", json!({}), 300, || async {
        Ok(dates(&state).await)
    })
    .await
}

async fn history_route(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<HistoryQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    let limit = crate::extract::pydantic_int("limit", &q.limit)?;
    crate::modules::common::cached_ok(
        &state,
        "api:auction",
        "history",
        json!({"limit": limit}),
        300,
        || async { history(&state, limit).await },
    )
    .await
}

#[derive(Debug, Deserialize, Default)]
struct ValidationRecomputeQuery {
    #[serde(default = "max_dates_default")]
    max_dates: String,
    #[serde(default)]
    force: Option<String>,
}

async fn validation_route(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<ValidationQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    let max_dates = crate::extract::pydantic_int("max_dates", &q.max_dates)?;
    Ok(success(validation::validation(&state, max_dates).await?))
}

async fn validation_job_route(
    State(_state): State<AppState>,
    user: AuthUser,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    Ok(success(validation::validation_job_state()))
}

async fn validation_recompute_route(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<ValidationRecomputeQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let max_dates = crate::extract::pydantic_int("max_dates", &q.max_dates)?;
    let force = crate::extract::pydantic_bool_opt("force", q.force.as_deref())?.unwrap_or(true);
    let out = validation::start_validation_job(&state, max_dates, force, "manual").await?;
    Ok(success(out))
}

async fn capture_route(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<CaptureQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let force = crate::extract::pydantic_bool_opt("force", q.force.as_deref())?.unwrap_or(false);
    let r = capture(&state, Some(&q.date), force).await?;
    Ok(success(r))
}

// ---------------------------------------------------------------- 读接口辅助
pub async fn dates(state: &AppState) -> Value {
    state
        .cache
        .local_json("api:auction/dates", 20, || async {
            let ds = astore::call_auction_dates(state).await.unwrap_or_default();
            Ok(json!({"dates": ds, "latest": ds.last()}))
        })
        .await
        .unwrap_or_else(|_| json!({"dates": [], "latest": null}))
}

pub async fn history(state: &AppState, limit: i64) -> AppResult<Value> {
    let cap = limit.clamp(1, 500);
    let have: std::collections::HashSet<String> = astore::call_auction_daily_stat_dates(state)
        .await?
        .into_iter()
        .collect();
    let missing: Vec<String> = astore::call_auction_dates(state)
        .await?
        .into_iter()
        .filter(|d| !have.contains(d))
        .collect();
    if !missing.is_empty() {
        match astore::rebuild_call_auction_daily_stats(state, &missing).await {
            Ok(n) => tracing::info!("竞价按日汇总回补 {n} 天（明细有快照但汇总缺失）"),
            Err(e) => tracing::error!("竞价按日汇总回补失败，历史走势可能缺最近几天：{e}"),
        }
    }
    let rows = astore::call_auction_daily_stats(state, cap).await?;
    let latest = rows
        .last()
        .and_then(|r| r.get("date").cloned())
        .unwrap_or(Value::Null);
    Ok(json!({"items": rows, "latest": latest}))
}

pub async fn read_quality(state: &AppState, d: &str) -> Option<Value> {
    let raw = crate::db::get_meta(&state.db, &format!("{META_QUALITY}{d}"))
        .await
        .ok()
        .flatten()?;
    if raw.is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(&raw) {
        Ok(v @ Value::Object(_)) => Some(v),
        _ => None,
    }
}

pub async fn attempts(state: &AppState, d: &str) -> i64 {
    crate::db::get_meta(&state.db, &format!("{META_ATTEMPTS}{d}"))
        .await
        .ok()
        .flatten()
        .and_then(|x| x.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0)
}

/// 当日自由流通股本映射（进程内按日缓存，失败返回空表）。
pub async fn free_float_shares(state: &AppState, d: &str) -> HashMap<String, f64> {
    {
        let guard = ffs_cache().lock().unwrap_or_else(|e| e.into_inner());
        if guard.0 == d && !guard.1.is_empty() {
            return guard.1.clone();
        }
    }
    let got = upstream::fetch_free_float_shares(state).await;
    if !got.is_empty() {
        let mut guard = ffs_cache().lock().unwrap_or_else(|e| e.into_inner());
        *guard = (d.to_string(), got.clone());
    }
    got
}

/// 清理过期快照（保留 120 天），由调度器每日调用。
pub async fn prune_once(state: &AppState, d: &str) -> AppResult<u64> {
    let deleted = astore::prune_call_auction_snapshot(state, KEEP_DAYS).await?;
    if deleted > 0 {
        tracing::info!("竞价快照 {d} 清理过期 {deleted} 行（保留 {KEEP_DAYS} 天）");
    }
    Ok(deleted)
}

async fn refresh_daily_stat(state: &AppState, d: &str, rows: &[RowMap]) {
    let stat = aqs::daily_stat_of(d, rows);
    if let Err(e) = astore::save_call_auction_daily_stat(state, &[stat]).await {
        tracing::error!("竞价按日汇总 {d} 写入失败（快照已落库，历史走势稍后可回补）：{e}");
    }
}

fn parse_iso(s: &str) -> Option<chrono::NaiveDateTime> {
    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
        .ok()
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|x| x.naive_local())
        })
}

// ---------------------------------------------------------------- 采集
pub async fn capture(state: &AppState, date_: Option<&str>, force: bool) -> AppResult<Value> {
    let now = crate::time::now_cn();
    let today = now.format("%Y%m%d").to_string();
    let d = date_
        .filter(|x| !x.is_empty())
        .unwrap_or(&today)
        .to_string();
    if d != today {
        return Ok(json!({
            "date": d, "status": "unsupported", "count": 0,
            "message": "免费行情只有当下快照，历史日期无法补抓（需 Tushare 付费接口）",
        }));
    }
    if crate::db::get_fetch_meta(&state.db, &d, "call_auction")
        .await?
        .is_some()
        && !force
    {
        return Ok(json!({"date": d, "status": "cached", "count": 0, "message": "今日已采集"}));
    }
    if !force {
        if let Some(raw) = crate::db::get_meta(&state.db, &format!("{META_RETRY}{d}")).await? {
            if !raw.is_empty() {
                if let Some(until) = parse_iso(&raw) {
                    if now.naive_local() < until {
                        return Ok(
                            json!({"date": d, "status": "retry_later", "count": 0, "message": "上次采集不完整，冷却中"}),
                        );
                    }
                }
            }
        }
    }

    let attempts = attempts(state, &d).await + 1;
    crate::db::set_meta(
        &state.db,
        &format!("{META_ATTEMPTS}{d}"),
        &attempts.to_string(),
    )
    .await?;
    let started = Instant::now();
    let (raw, dead, total) = upstream::fetch_call_auction_spot(state).await;
    capture_apply(state, &d, attempts, started, raw, dead, total).await
}

/// 采集结果落库/汇总/缓存（`capture` 的纯数据部分，供单元测试注入行情夹具）。
/// 用本地复权因子二次校验竞价昨收（仅除权日且偏差 > 0.011 时修正）。
async fn verify_pre_close(state: &AppState, rows: &mut [RowMap], d: &str) -> usize {
    let codes: Vec<String> = rows
        .iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    if codes.is_empty() {
        return 0;
    }
    let series_map = match crate::store::load_factor_series(&state.db, &codes).await {
        Ok(m) => m,
        Err(_) => return 0,
    };
    let prev_map = match crate::store::prev_raw_bars(&state.db, &codes, d).await {
        Ok(m) => m,
        Err(_) => return 0,
    };
    let mut fixed = 0usize;
    for r in rows.iter_mut() {
        let code = match r.get("code").and_then(Value::as_str) {
            Some(c) => c.to_string(),
            None => continue,
        };
        let Some(prev) = prev_map.get(&code) else {
            continue;
        };
        let prev_close = prev
            .get("close")
            .and_then(Value::as_f64)
            .filter(|v| *v != 0.0);
        let quoted = r
            .get("pre_close")
            .and_then(Value::as_f64)
            .filter(|v| *v != 0.0);
        let (Some(prev_close), Some(quoted)) = (prev_close, quoted) else {
            continue;
        };
        let Some(series) = series_map.get(&code) else {
            continue;
        };
        if series.is_empty() {
            continue;
        }
        let prev_date = prev
            .get("date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let f_prev = series.at(&prev_date);
        let f_cur = series.at(d);
        if f_cur <= f_prev + 1e-9 {
            continue;
        }
        let Some(expected) =
            crate::adjust::reference_prev_close(Some(prev_close), &prev_date, d, series)
        else {
            continue;
        };
        if (expected - quoted).abs() <= 0.011 {
            continue;
        }
        r.insert("pre_close".into(), json!(expected));
        if let Some(op) = r.get("open").and_then(Value::as_f64).filter(|v| *v != 0.0) {
            r.insert(
                "gap_pct".into(),
                json!(crate::modules::common::py_round(
                    (op / expected - 1.0) * 100.0,
                    2
                )),
            );
        }
        fixed += 1;
    }
    fixed
}

async fn capture_apply(
    state: &AppState,
    d: &str,
    attempts: i64,
    started: Instant,
    raw: Vec<RowMap>,
    dead: Vec<String>,
    total: usize,
) -> AppResult<Value> {
    let fetched = raw.len();
    let (mut kept, stale, outside) = filter_kept(raw, d, QUOTE_HM);
    crate::codes::retain_non_bj_rows(&mut kept, &["code"]);
    let pre_close_fixed = verify_pre_close(state, &mut kept, d).await;

    // 自由流通市值 = 自由流通股本 × 竞价价；缺股本的票留 None。
    let ffs = if kept.is_empty() {
        HashMap::new()
    } else {
        free_float_shares(state, d).await
    };
    let mut n_ffmv = 0usize;
    for r in kept.iter_mut() {
        let shares = r
            .get("code")
            .and_then(Value::as_str)
            .and_then(|c| ffs.get(c))
            .copied();
        let price = fv(r, "price");
        match (shares.filter(|s| *s != 0.0), price.filter(|p| *p > 0.0)) {
            (Some(sh), Some(p)) => {
                r.insert("free_float_mv".into(), json!(sh * p));
                n_ffmv += 1;
            }
            _ => {
                r.insert("free_float_mv".into(), Value::Null);
            }
        }
    }

    let mut stamps: Vec<String> = kept
        .iter()
        .filter_map(|r| {
            r.get("captured_at")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    stamps.sort();
    let cov = coverage(kept.len(), total);
    let stats = json!({
        "fetched": fetched,
        "kept": kept.len(),
        "total": total,
        "coverage": cov,
        "stale_date": stale,
        "outside_window": outside,
        "dead_batches": dead.len(),
        "free_float_mv": n_ffmv,
        "pre_close_fixed": pre_close_fixed,
        "fetch_sec": crate::modules::common::py_round(started.elapsed().as_secs_f64(), 1),
        "ts_min": stamps.first().cloned(),
        "ts_max": stamps.last().cloned(),
        "attempt": attempts,
    });

    let mut n = 0usize;
    if !kept.is_empty() {
        n = astore::save_call_auction_snapshot(state, &kept).await?;
        refresh_daily_stat(state, d, &kept).await;
        state.cache.invalidate_prefix("api:auction").await;
        state
            .cache
            .invalidate_prefix(&format!("{DAY_KEY}{d}"))
            .await;
    }
    crate::db::set_meta(&state.db, &format!("{META_QUALITY}{d}"), &stats.to_string()).await?;
    if !kept.is_empty() {
        if let Ok(payload) = snapshot::snapshot_all(state, d).await {
            set_day_cache(state, d, &payload).await;
        }
    }

    let ok = !kept.is_empty() && is_complete(cov, MIN_COVERAGE);
    if ok {
        crate::db::set_fetch_meta(&state.db, d, "call_auction").await?;
        crate::db::set_meta(&state.db, &format!("{META_RETRY}{d}"), "").await?;
        crate::db::set_meta(&state.db, &format!("{META_ATTEMPTS}{d}"), "0").await?;
        tracing::info!(
            "竞价快照 {d} 落库 {n} 行，覆盖 {}%",
            crate::modules::common::py_round(cov.unwrap_or(0.0) * 100.0, 1)
        );
        let reason = format!("capture:{d}");
        match validation::schedule_validation_job(state, 120, &reason, false).await {
            Ok(v) => {
                if v.get("started").and_then(Value::as_bool) == Some(true) {
                    tracing::info!("auction: 历史验证后台计算已触发（{reason}）");
                }
            }
            Err(e) => tracing::warn!("auction: 触发历史验证后台计算失败（{reason}）：{e}"),
        }
        return Ok(merged(
            json!({"date": d, "status": "ok", "count": n}),
            &stats,
        ));
    }

    let status = if kept.is_empty() { "empty" } else { "degraded" };
    let final_attempt = attempts >= MAX_ATTEMPTS;
    let message = if final_attempt {
        crate::db::set_fetch_meta(&state.db, d, "call_auction").await?;
        crate::db::set_meta(&state.db, &format!("{META_RETRY}{d}"), "").await?;
        "已达重试上限，今日快照不完整（见覆盖率）".to_string()
    } else {
        let delay = RETRY_SEC * attempts.min(3);
        let until = (crate::time::now_cn() + chrono::Duration::seconds(delay))
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string();
        crate::db::set_meta(&state.db, &format!("{META_RETRY}{d}"), &until).await?;
        if !kept.is_empty() {
            "覆盖率不足 97%".to_string()
        } else {
            "行情时间戳不在 9:25~9:30 窗口，或全部停牌/无竞价成交".to_string()
        }
    };
    tracing::warn!(
        "竞价快照 {d} {status}：有效 {}/{total}，失败批 {}，第 {attempts} 次{}",
        kept.len(),
        dead.len(),
        if final_attempt {
            "（收尾）"
        } else {
            "（将重试）"
        }
    );
    Ok(merged(
        json!({"date": d, "status": status, "count": n, "message": message}),
        &stats,
    ))
}

/// `{...base, **stats}`：stats 覆盖同名键。
fn merged(base: Value, stats: &Value) -> Value {
    let mut m = match base {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if let Value::Object(s) = stats {
        for (k, v) in s {
            m.insert(k.clone(), v.clone());
        }
    }
    Value::Object(m)
}

// ---------------------------------------------------------------- 当日缓存
pub async fn get_day_cache(state: &AppState, d: &str) -> Option<Value> {
    state.cache.get_json(&format!("{DAY_KEY}{d}")).await
}

pub async fn set_day_cache(state: &AppState, d: &str, payload: &Value) {
    state
        .cache
        .set_json(&format!("{DAY_KEY}{d}"), payload, DAY_TTL)
        .await;
}

/// 读或构建某日完整结果（含 AQS 与全部列表），缓存 23h30m。
pub async fn day_snapshot(state: &AppState, d: &str) -> AppResult<Value> {
    if let Some(cached) = get_day_cache(state, d).await {
        return Ok(cached);
    }
    let payload = snapshot::snapshot_all(state, d).await?;
    set_day_cache(state, d, &payload).await;
    Ok(payload)
}

/// 供测试/调度：把 `_f` 语义（有限浮点）暴露为公共函数。
pub fn finite(v: Option<&Value>) -> Option<f64> {
    value_f(v)
}

/// 调度器 09:26~09:29 每 20s 调用：抓当日竞价快照（meta 保证每日只成功一次）。
pub async fn scheduled_capture(state: &AppState) -> AppResult<Value> {
    capture(state, None, false).await
}

/// 热榜循环内每日一次的竞价快照清理（与采集成功与否无关）。
pub async fn scheduled_prune(state: &AppState) -> AppResult<u64> {
    let today = crate::time::today_ymd();
    prune_once(state, &today).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_quote(ts: &str, code: &str) -> RowMap {
        let mut m = RowMap::new();
        m.insert("code".into(), Value::from(code));
        m.insert("name".into(), Value::from("浦发银行"));
        m.insert("open".into(), json!(10.0));
        m.insert("pre_close".into(), json!(9.85));
        m.insert("gap_pct".into(), json!(1.52));
        m.insert("vol".into(), json!(1000.0));
        m.insert("amount".into(), json!(10000.0));
        m.insert("turnover".into(), json!(1.2));
        m.insert("volume_ratio".into(), json!(2.0));
        m.insert("float_mv".into(), json!(100000000.0));
        m.insert("ts".into(), Value::from(ts));
        m
    }

    /// 用可控行情夹具验证 POST /api/auction/capture 的成功采集路径：
    /// 有效时间戳（当日 09:25~09:29）、覆盖率达标 → 落库 + 按日汇总 + 完成标记 + cached。
    #[tokio::test]
    async fn capture_success_path_saves_snapshot_and_marks_day() {
        let _vg = validation::VALIDATION_LOCK.lock().await;
        validation::reset_validation_runtime();
        let d = crate::time::today_ymd();
        let ts = format!("{d}092530");
        let tmp = std::env::temp_dir().join(format!(
            "oneday-auction-capture-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir temp");
        let old_data = std::env::var("STOCK_DATA_DIR").ok();
        let old_url = std::env::var("STOCK_DATABASE_URL").ok();
        std::env::set_var("STOCK_DATA_DIR", &tmp);
        std::env::remove_var("STOCK_DATABASE_URL");
        let cfg = crate::config::Config::load();
        let state = AppState::new(cfg).await.expect("state");
        {
            let mut g = ffs_cache().lock().unwrap_or_else(|e| e.into_inner());
            *g = (
                d.clone(),
                HashMap::from([("600000".to_string(), 1_000_000.0)]),
            );
        }
        let raw = vec![sample_quote(&ts, "600000")];
        let res = capture_apply(&state, &d, 1, Instant::now(), raw, Vec::new(), 1)
            .await
            .expect("capture_apply");
        assert_eq!(res["date"], d.as_str());
        assert_eq!(res["status"], "ok");
        assert_eq!(res["count"], 1);
        assert_eq!(res["fetched"], 1);
        assert_eq!(res["kept"], 1);
        assert_eq!(res["total"], 1);
        assert_eq!(res["coverage"], 1.0);
        assert_eq!(res["stale_date"], 0);
        assert_eq!(res["outside_window"], 0);
        assert_eq!(res["dead_batches"], 0);
        assert_eq!(res["free_float_mv"], 1);
        assert_eq!(res["ts_min"], ts.as_str());
        assert_eq!(res["ts_max"], ts.as_str());
        assert_eq!(res["attempt"], 1);
        // 完成标记与快照落库
        assert!(crate::db::get_fetch_meta(&state.db, &d, "call_auction")
            .await
            .expect("meta")
            .is_some());
        let rows = astore::call_auction_rows(&state, &d).await.expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["code"], "600000");
        assert_eq!(rows[0]["date"], d.as_str());
        assert_eq!(rows[0]["price"], 10.0);
        assert_eq!(rows[0]["pre_close"], 9.85);
        assert_eq!(rows[0]["gap_pct"], 1.52);
        assert_eq!(rows[0]["vol"], 1000.0);
        assert_eq!(rows[0]["amount"], 10000.0);
        assert_eq!(rows[0]["float_mv"], 100_000_000.0);
        assert_eq!(rows[0]["free_float_mv"], 10_000_000.0);
        assert_eq!(rows[0]["turnover"], 1.2);
        assert_eq!(rows[0]["volume_ratio"], 2.0);
        assert_eq!(rows[0]["captured_at"], ts.as_str());
        // 按日汇总同步刷新
        let daily_stats = astore::call_auction_daily_stats(&state, 10)
            .await
            .expect("daily_stat");
        assert!(daily_stats
            .iter()
            .any(|r| r.get("date").and_then(Value::as_str) == Some(d.as_str())));
        // 成功后再次 capture（非 force）命中当日已采集
        // 等采集触发的后台验证任务结束，避免临时库清理后仍在运行
        for _ in 0..200 {
            let st = validation::validation_job_state();
            if st["running"] == false && st["status"] != "running" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        validation::reset_validation_runtime();
        let second = capture(&state, None, false).await.expect("second");
        assert_eq!(second["status"], "cached");
        // 装配当日完整快照
        let snap = snapshot::snapshot_all(&state, &d).await.expect("snap");
        assert_eq!(snap["total"], 1);
        {
            let mut g = ffs_cache().lock().unwrap_or_else(|e| e.into_inner());
            *g = (String::new(), HashMap::new());
        }
        let _ = std::fs::remove_dir_all(&tmp);
        match old_data {
            Some(v) => std::env::set_var("STOCK_DATA_DIR", v),
            None => std::env::remove_var("STOCK_DATA_DIR"),
        }
        match old_url {
            Some(v) => std::env::set_var("STOCK_DATABASE_URL", v),
            None => std::env::remove_var("STOCK_DATABASE_URL"),
        }
    }

    #[tokio::test]
    async fn validation_http_contract_read_job_and_recompute() {
        let _vg = validation::VALIDATION_LOCK.lock().await;
        validation::reset_validation_runtime();
        let tmp = std::env::temp_dir().join(format!(
            "oneday-auction-http-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg =
            crate::config::Config::for_test(&tmp, format!("sqlite://{}/stock.db", tmp.display()));
        let state = AppState::new(cfg).await.expect("state");
        state.bootstrap_security().await;
        let uid = crate::db::fetch_scalar_i64(
            &state.db,
            "SELECT id FROM users WHERE role = 'super_admin' LIMIT 1",
            &[],
        )
        .await
        .unwrap()
        .unwrap();
        let token = crate::security::create_session(&state, uid).await.unwrap();
        let app = crate::app::build_app(state.clone());
        let call = |method: &str, uri: &str, auth: Option<&str>| {
            let app = app.clone();
            let method = method.to_string();
            let uri = uri.to_string();
            let auth = auth.map(str::to_string);
            async move {
                use tower::ServiceExt;
                let mut b = axum::http::Request::builder()
                    .method(method.as_str())
                    .uri(&uri);
                if let Some(t) = auth {
                    b = b.header("Authorization", format!("Bearer {t}"));
                }
                let resp = app
                    .oneshot(b.body(axum::body::Body::empty()).unwrap())
                    .await
                    .unwrap();
                let status = resp.status();
                let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                (status, body)
            }
        };
        // 未登录 → 401
        let (status, body) = call("GET", "/api/auction/validation", None).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        assert_eq!(body["message"], "需要登录");

        // 非法 detail → 422
        let (status, body) =
            call("GET", "/api/auction/snapshot?detail=notabool", Some(&token)).await;
        assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body["message"].as_str().unwrap_or("").contains("detail"));

        // 缺缓存只读返回 ready=false/stale=true，不触发后台任务
        let (status, body) = call("GET", "/api/auction/validation", Some(&token)).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["code"], 0);
        assert_eq!(body["data"]["ready"], false);
        assert_eq!(body["data"]["stale"], true);
        assert_eq!(body["data"]["job"]["status"], "idle");

        let (status, body) = call("GET", "/api/auction/validation/job", Some(&token)).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["data"]["status"], "idle");
        assert_eq!(body["data"]["running"], false);

        // 非法 force → 422
        let (status, body) = call(
            "POST",
            "/api/auction/validation/recompute?force=maybe",
            Some(&token),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body["message"].as_str().unwrap_or("").contains("force"));

        // 手动触发后台重算（空库立即完成）
        let (status, body) = call(
            "POST",
            "/api/auction/validation/recompute?max_dates=120&force=true",
            Some(&token),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["code"], 0);
        assert_eq!(body["data"]["started"], true);
        assert_eq!(body["data"]["running"], true);
        assert!(body["data"]["task_id"].as_str().unwrap().starts_with("av"));
        let mut st = validation::validation_job_state();
        for _ in 0..200 {
            if st["status"] == "done" || st["status"] == "failed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            st = validation::validation_job_state();
        }
        assert_eq!(st["status"], "done", "{st}");
        let (status, body) =
            call("GET", "/api/auction/validation?max_dates=120", Some(&token)).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["data"]["ready"], true);
        assert_eq!(body["data"]["stale"], false);
        assert_eq!(body["data"]["job"]["status"], "done");
        validation::reset_validation_runtime();
    }
}
