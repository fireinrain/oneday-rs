//! K线历史回补（按年分片、随开随关）与管理接口，对齐 `app/backfill.py` 与
//! `app/routers/backfill_admin.py`。
use std::sync::{Mutex, OnceLock};

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::db;
use crate::error::{AppError, AppResult};
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;
use crate::store;

/// 历史回补的最早年份（管理页、auto 检测、调度 fallback 共用）。
pub const BF_YEAR_FROM: i32 = 2008;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/admin/backfill",
            post(backfill_control).get(backfill_status),
        )
        .route("/api/admin/backfill/delete", post(backfill_delete))
        .route(
            "/api/admin/backfill/rebuild-coverage",
            post(backfill_rebuild_coverage),
        )
        .route("/api/admin/backfill/daily-run", post(backfill_daily_run))
        .route(
            "/api/admin/backfill/daily-task/{tid}",
            get(backfill_daily_task),
        )
        .route(
            "/api/admin/backfill/market-amount",
            post(import_market_amount),
        )
}

#[derive(Default)]
struct RunState {
    off: bool,
    year: Option<i32>,
    done: i64,
    total: i64,
    code: String,
    cancelled: bool,
}

fn run_state() -> &'static Mutex<RunState> {
    static S: OnceLock<Mutex<RunState>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(RunState {
            off: true,
            ..Default::default()
        })
    })
}

/// 请求停止：当前标的拉完后退出。
pub fn kill() {
    run_state().lock().unwrap_or_else(|e| e.into_inner()).off = true;
}

/// 当前回补进度。
pub fn running() -> Value {
    let g = run_state().lock().unwrap_or_else(|e| e.into_inner());
    json!({
        "on": !g.off && g.year.is_some(),
        "year": g.year,
        "done": g.done,
        "total": g.total,
        "code": g.code,
        "cancelled": g.cancelled,
    })
}

fn next_day(d: &str) -> String {
    crate::time::next_day(d)
}

/// 收盘前（15:30 前）回补截止到前一自然日，避免写入当日盘中未收盘数据。
fn safe_today(raw: &str) -> String {
    use chrono::Timelike;
    let now = crate::time::now_cn();
    if (now.hour(), now.minute()) < (15, 30) {
        return crate::time::prev_day(raw);
    }
    raw.to_string()
}

/// 年末截止日落到该年最后一个交易日（<= cap）；日历缺失时退回 cap。
async fn last_trading_day(state: &AppState, year: i32, cap: &str) -> String {
    match store::get_calendar_year(&state.db, year).await {
        Ok(cal) => {
            if let Some(d) = cal.iter().filter(|d| d.as_str() <= cap).max() {
                return d.clone();
            }
            tracing::warn!("backfill: {year} 年交易日历为空，y_end 退回 {cap}");
        }
        Err(e) => tracing::warn!("backfill: {year} 年交易日历不可用，y_end 退回 {cap}：{e}"),
    }
    cap.to_string()
}

/// 补全某年份的日线（增量段），返回本年度统计。
pub async fn backfill_year(
    state: &AppState,
    year: i32,
    today: &str,
    force: bool,
) -> AppResult<Value> {
    let today = safe_today(today);
    let y_start = format!("{year}0101");
    let cap = format!("{year}1231");
    let cap = if cap.as_str() < today.as_str() {
        cap
    } else {
        today.clone()
    };
    let y_end = last_trading_day(state, year, &cap).await;
    let mut codes: Vec<String> = store::get_stock_list(&state.db)
        .await?
        .into_iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    codes.sort();
    codes.dedup();
    {
        let mut g = run_state().lock().unwrap_or_else(|e| e.into_inner());
        *g = RunState {
            off: false,
            year: Some(year),
            total: codes.len() as i64,
            ..Default::default()
        };
    }

    let mut fetched = 0usize;
    let mut cached = 0usize;
    let mut failed = 0usize;
    for (idx, code) in codes.iter().enumerate() {
        if run_state().lock().unwrap_or_else(|e| e.into_inner()).off {
            run_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .cancelled = true;
            break;
        }
        {
            let mut g = run_state().lock().unwrap_or_else(|e| e.into_inner());
            g.done = idx as i64 + 1;
            g.code = code.clone();
        }
        let last = store::get_kline_last_before(&state.db, code, &y_end).await?;
        if !force
            && last
                .as_deref()
                .map(|l| l >= y_end.as_str())
                .unwrap_or(false)
        {
            cached += 1;
            continue;
        }
        let s = match last {
            Some(l) if l >= y_start => next_day(&l),
            _ => y_start.clone(),
        };
        let Some(sd) = crate::time::parse_ymd(&s) else {
            failed += 1;
            continue;
        };
        let Some(ed) = crate::time::parse_ymd(&y_end) else {
            failed += 1;
            continue;
        };
        match store::ensure_kline_tx(
            &state.http,
            &state.db,
            state.ths.as_ref(),
            Some(&state.config.tdx),
            code,
            sd,
            ed,
        )
        .await
        {
            Ok(n) => fetched += n,
            Err(e) => {
                failed += 1;
                tracing::warn!(
                    "backfill: {code}/{year} 失败：{}",
                    e.message().chars().take(80).collect::<String>()
                );
            }
        }
    }

    let cancelled = run_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cancelled;
    let off = run_state().lock().unwrap_or_else(|e| e.into_inner()).off;
    if !off {
        db::set_fetch_meta(&state.db, &year.to_string(), "backfill").await?;
    }
    if let Err(e) = db::refresh_kline_year_stat(&state.db).await {
        tracing::warn!("backfill: {year} 年汇总重算失败：{e}");
    }
    {
        let mut g = run_state().lock().unwrap_or_else(|e| e.into_inner());
        g.year = None;
        g.done = 0;
        g.total = 0;
        g.code = String::new();
    }
    Ok(
        json!({"year": year, "fetched": fetched, "cached": cached, "failed": failed, "cancelled": cancelled}),
    )
}

/// 各年份补全覆盖度（Redis 缓存 5 分钟，前缀 `bf`）。
pub async fn kline_year_status(state: &AppState, years: &[i32]) -> AppResult<Value> {
    let kwargs = json!({"years": years});
    let cached = state
        .cache
        .cached_result("bf", "backfill/kline_year_status", kwargs, 300, || async {
            compute_year_status(state, years).await
        })
        .await?;
    Ok(cached)
}

async fn compute_year_status(state: &AppState, years: &[i32]) -> AppResult<Value> {
    let today = safe_today(&crate::time::today_ymd());
    // 对齐源 `store.kline_year_code_counts()`：汇总表为空且 daily_kline 非空时自动重算一次
    let mut rows = db::fetch_all(
        &state.db,
        "SELECT year, code, cnt FROM kline_year_code_cnt",
        &[],
    )
    .await?;
    if rows.is_empty() && db::exists(&state.db, "SELECT 1 FROM daily_kline LIMIT 1", &[]).await? {
        let _ = db::refresh_kline_year_stat(&state.db).await;
        rows = db::fetch_all(
            &state.db,
            "SELECT year, code, cnt FROM kline_year_code_cnt",
            &[],
        )
        .await?;
    }
    let mut per: std::collections::HashMap<String, std::collections::HashMap<String, i64>> =
        std::collections::HashMap::new();
    for r in rows {
        let y = r
            .get("year")
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
            .unwrap_or_default();
        let code = r
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if code.is_empty() || crate::codes::is_bj_code(&code) {
            continue;
        }
        let cnt = r.get("cnt").and_then(Value::as_i64).unwrap_or(0);
        per.entry(y).or_default().insert(code, cnt);
    }
    let total_codes = store::get_stock_list(&state.db)
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str))
        .collect::<std::collections::HashSet<_>>()
        .len();
    let mut out: Vec<Value> = Vec::new();
    for y in years {
        // 对齐源 `backfill.kline_year_status`：缺失年份先尝试拉取交易日历
        if !store::calendar_year_exists(&state.db, *y)
            .await
            .unwrap_or(false)
        {
            if let Err(e) = crate::modules::system::ensure_calendar_year(state, *y).await {
                tracing::warn!(
                    "backfill: {} 交易日历补拉失败：{}",
                    y,
                    e.message().chars().take(80).collect::<String>()
                );
            }
        }
        let cal: Vec<String> = store::get_calendar_year(&state.db, *y)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.as_str() <= today.as_str())
            .collect();
        let tdays = cal.len() as i64;
        let mut covered = 0;
        let mut present = 0;
        if let Some(m) = per.get(&y.to_string()) {
            for cnt in m.values() {
                present += 1;
                if *cnt >= tdays {
                    covered += 1;
                }
            }
        }
        let done = db::get_fetch_meta(&state.db, &y.to_string(), "backfill")
            .await?
            .is_some();
        out.push(json!({
            "year": y,
            "trading_days": if tdays > 0 { Value::from(tdays) } else { Value::Null },
            "present": present,
            "covered": covered,
            "total_codes": total_codes,
            "done": done,
        }));
    }
    Ok(Value::Array(out))
}

/// 区间内尚未补全的年份（只认完成标记）。
pub async fn pending_years(state: &AppState, years: &[i32], force: bool) -> AppResult<Vec<i32>> {
    if force {
        let mut y = years.to_vec();
        y.sort();
        return Ok(y);
    }
    let mut out = Vec::new();
    for y in years {
        if db::get_fetch_meta(&state.db, &y.to_string(), "backfill")
            .await?
            .is_none()
        {
            out.push(*y);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- DTO
#[derive(Debug, Deserialize)]
struct BackfillStartRequest {
    #[serde(default = "year_from_default")]
    year_from: i32,
    #[serde(default)]
    year_to: Option<i32>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    auto: bool,
    #[serde(default = "start_default")]
    action: String,
}
fn year_from_default() -> i32 {
    BF_YEAR_FROM
}
fn start_default() -> String {
    "start".into()
}

#[derive(Debug, Deserialize)]
struct BackfillDeleteRequest {
    year: i32,
    #[serde(default = "true_default")]
    #[allow(dead_code)]
    confirm: bool,
}
fn true_default() -> bool {
    true
}

#[derive(Debug, Deserialize, Default)]
struct StatusQuery {
    #[serde(default)]
    coverage: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DailyRunQuery {
    #[serde(default)]
    light_only: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MarketAmountRow {
    date: String,
    #[serde(default)]
    sh_amount: Option<f64>,
    #[serde(default)]
    sz_amount: Option<f64>,
    #[serde(default)]
    total_amount: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct MarketAmountImport {
    rows: Vec<MarketAmountRow>,
}

// ---------------------------------------------------------------- 路由
async fn backfill_control(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(req): ApiJson<BackfillStartRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    if req.action == "stop" {
        db::set_meta(&state.db, "history_backfill", "0").await?;
        kill();
        return Ok(success(
            json!({"on": false, "message": "已停止回补（当前标的最多再拉完本品即退出）"}),
        ));
    }
    if req.action != "start" {
        return Ok(success(
            json!({"on": false, "message": format!("未知动作 {}", req.action)}),
        ));
    }
    let switch_on = db::get_meta(&state.db, "history_backfill")
        .await?
        .as_deref()
        == Some("1");
    let is_running = running()
        .get("on")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if switch_on && is_running {
        return Ok(success(
            json!({"on": true, "message": "回补正在运行中，请先停止再调整范围"}),
        ));
    }
    let now_year = crate::time::now_cn()
        .format("%Y")
        .to_string()
        .parse::<i32>()
        .unwrap_or(2026);
    let (fr, to) = if req.auto {
        (BF_YEAR_FROM, now_year)
    } else {
        (req.year_from, req.year_to.unwrap_or(now_year))
    };
    if fr < BF_YEAR_FROM {
        return Ok(success(
            json!({"on": false, "message": format!("年份不能早于 {BF_YEAR_FROM}")}),
        ));
    }
    if fr > to {
        return Ok(success(
            json!({"on": false, "message": "year_from 不能大于 year_to"}),
        ));
    }
    let years: Vec<i32> = (fr..=to).collect();
    let todo = pending_years(&state, &years, req.force).await?;
    if todo.is_empty() {
        if req.auto {
            return Ok(success(
                json!({"on": false, "pending": [], "message": format!("{fr}~{to} 全部年份均已补全，无需回补")}),
            ));
        }
        return Ok(success(
            json!({"on": false, "pending": [], "message": format!("{fr} 年已有完成标记，如需重拉请勾选「强制重拉」")}),
        ));
    }
    db::set_meta(&state.db, "history_backfill_from", &fr.to_string()).await?;
    db::set_meta(&state.db, "history_backfill_to", &to.to_string()).await?;
    db::set_meta(
        &state.db,
        "history_backfill_force",
        if req.force { "1" } else { "0" },
    )
    .await?;
    db::set_meta(&state.db, "history_backfill", "1").await?;
    let scope = if req.auto {
        format!("{fr}~{to}")
    } else {
        fr.to_string()
    };
    let joined = todo
        .iter()
        .map(|y| y.to_string())
        .collect::<Vec<_>>()
        .join("、");
    Ok(success(json!({
        "on": true,
        "pending": todo,
        "message": format!("检测到 {} 个待补年份（{scope}），已按顺序回补：{joined}", todo.len()),
    })))
}

async fn backfill_delete(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(req): ApiJson<BackfillDeleteRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let now_year: i32 = crate::time::now_cn()
        .format("%Y")
        .to_string()
        .parse()
        .unwrap_or(2026);
    let y = req.year;
    if !(1990..=now_year).contains(&y) {
        return Ok(success(
            json!({"deleted": 0, "message": format!("年份 {y} 不在支持范围（1990~{now_year}）")}),
        ));
    }
    let run = running();
    if run.get("on").and_then(Value::as_bool).unwrap_or(false)
        && run.get("year").and_then(Value::as_i64) == Some(y as i64)
    {
        return Ok(success(
            json!({"deleted": 0, "message": format!("{y} 年正在补全中，请先停止该年再删除")}),
        ));
    }
    let n = store::delete_kline_year(&state.db, y).await?;
    db::set_meta(&state.db, &format!("fetch:backfill:{y}"), "").await?;
    let cleared = state.cache.invalidate_prefix("bf").await
        + state.cache.invalidate_prefix("api:review").await;
    Ok(success(json!({
        "deleted": n,
        "cache_cleared": cleared,
        "message": if n > 0 { format!("已删除 {y} 年 {n} 行日K数据") } else { format!("{y} 年没有日K数据") },
    })))
}

async fn backfill_status(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<StatusQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let coverage =
        crate::extract::pydantic_bool_opt("coverage", q.coverage.as_deref())?.unwrap_or(false);
    let on = db::get_meta(&state.db, "history_backfill")
        .await?
        .as_deref()
        == Some("1");
    let now_year: i32 = crate::time::now_cn()
        .format("%Y")
        .to_string()
        .parse()
        .unwrap_or(2026);
    let force = db::get_meta(&state.db, "history_backfill_force")
        .await?
        .as_deref()
        == Some("1");
    let fr = db::get_meta(&state.db, "history_backfill_from")
        .await?
        .and_then(|x| x.parse::<i32>().ok())
        .unwrap_or(BF_YEAR_FROM)
        .max(BF_YEAR_FROM);
    let to = db::get_meta(&state.db, "history_backfill_to")
        .await?
        .and_then(|x| x.parse::<i32>().ok())
        .unwrap_or(now_year);
    let years: Vec<i32> = (BF_YEAR_FROM..=now_year).collect();
    let pending = pending_years(&state, &years, force).await?;
    let (cov, refreshed) = if coverage {
        let cov = kline_year_status(&state, &years).await?;
        let refreshed = db::fetch_one(
            &state.db,
            "SELECT refreshed_at FROM kline_year_stat LIMIT 1",
            &[],
        )
        .await
        .ok()
        .flatten()
        .and_then(|r| r.get("refreshed_at").cloned())
        .unwrap_or(Value::Null);
        (cov, refreshed)
    } else {
        (Value::Null, Value::Null)
    };
    Ok(success(json!({
        "on": on,
        "force": force,
        "range": {"from": fr, "to": to},
        "running": running(),
        "pending": pending,
        "pending_count": pending.len(),
        "coverage": cov,
        "refreshed_at": refreshed,
    })))
}

async fn backfill_rebuild_coverage(
    State(state): State<AppState>,
    user: AuthUser,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let (ys, cs) = db::refresh_kline_year_stat(&state.db).await?;
    let cleared = state.cache.invalidate_prefix("bf").await;
    Ok(success(json!({
        "years": ys,
        "code_years": cs,
        "cache_cleared": cleared,
        "message": format!("已重算按年汇总：{ys} 个年份、{cs} 个票年"),
    })))
}

async fn backfill_daily_run(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<DailyRunQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let light_only =
        crate::extract::pydantic_bool_opt("light_only", q.light_only.as_deref())?.unwrap_or(false);
    let st = state.clone();
    let tid = if light_only {
        state
            .tasks
            .submit(|| async move { crate::scheduler::run_light_only(&st).await })?
    } else {
        state
            .tasks
            .submit(|| async move { crate::scheduler::run_daily(&st, true).await })?
    };
    Ok(success(json!({
        "task_id": tid, "status": "running", "mode": if light_only { "light" } else { "full" },
    })))
}

async fn backfill_daily_task(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(tid): ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    match state.tasks.get(&tid) {
        None => Err(AppError::not_found("任务不存在或已过期")),
        Some(t) => Ok(success(t)),
    }
}

async fn import_market_amount(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<MarketAmountImport>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    if body.rows.is_empty() {
        return Err(AppError::bad_request("需要 rows 数组"));
    }
    if body.rows.len() > 500 {
        return Err(AppError::bad_request("单次最多 500 行"));
    }
    let mut cleaned: Vec<Value> = Vec::new();
    for r in &body.rows {
        let d = r.date.trim().to_string();
        if d.len() != 8 || !d.chars().all(|c| c.is_ascii_digit()) {
            return Err(AppError::bad_request(format!("日期须为 YYYYMMDD：{d}")));
        }
        let mut m = serde_json::Map::new();
        m.insert("date".into(), Value::from(d.clone()));
        let mut vals: std::collections::HashMap<&str, f64> = std::collections::HashMap::new();
        for (k, v) in [
            ("sh_amount", r.sh_amount),
            ("sz_amount", r.sz_amount),
            ("total_amount", r.total_amount),
        ] {
            let Some(v) = v else { continue };
            if v <= 0.0 || v > 100_000.0 {
                // Python str(float) 对整数值带 ".0"（如 -1.0）
                let vtxt = if v.fract() == 0.0 && v.is_finite() {
                    format!("{v:.1}")
                } else {
                    format!("{v}")
                };
                return Err(AppError::bad_request(format!(
                    "{d} {k} 超出合理范围：{vtxt}"
                )));
            }
            let v = crate::modules::common::py_round(v, 2);
            vals.insert(k, v);
            m.insert(k.into(), Value::from(v));
        }
        if !vals.contains_key("total_amount") {
            if let (Some(sh), Some(sz)) = (vals.get("sh_amount"), vals.get("sz_amount")) {
                let total = crate::modules::common::py_round(sh + sz, 2);
                m.insert("total_amount".into(), Value::from(total));
            } else {
                return Err(AppError::bad_request(format!("{d} 缺少可计算的总成交额")));
            }
        }
        db::upsert_row(&state.db, "market_amount", &m, &["date"]).await?;
        cleaned.push(Value::Object(m));
    }
    state.cache.invalidate_prefix("api:review").await;
    Ok(success(json!({"imported": cleaned.len(), "rows": cleaned})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bf_year_from_matches_source() {
        assert_eq!(BF_YEAR_FROM, 2008);
    }

    #[test]
    fn safe_today_clamps_before_close() {
        // 仅验证函数可调用且返回 8 位日期（时间相关分支由真实时钟决定）
        let d = safe_today("20261224");
        assert_eq!(d.len(), 8);
    }
}
