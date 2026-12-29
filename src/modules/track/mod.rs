//! 涨停跟踪模块（对齐 `app/routers/track.py`、`app/track/engine.py`、`app/track/support.py`）。
pub(crate) mod engine;
pub mod migrate;
pub mod repository;
mod support;

pub use engine::{CATCH_UP_LOOKBACK, MAX_TRACK_DAYS};

use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::{AppError, AppResult};
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/track/pool", get(get_pool))
        .route("/api/track/pool/{tid}", get(get_detail))
        .route("/api/track/ready", get(get_ready))
        .route("/api/track/summary", get(summary))
        .route("/api/track/task/{tid}", get(refresh_task))
        .route("/api/track/backtest-stats", get(backtest_stats))
        .route("/api/track/refresh", post(refresh))
        .route("/api/track/add", post(add))
        .route("/api/track/pool-from/{date}", post(pool_from_date))
        .route("/api/track/catch-up", post(catch_up))
        .route("/api/track/purge", post(purge))
        .route("/api/track/pool/{tid}/confirm", post(confirm_entry))
        .route("/api/track/pool/{tid}/exit", post(manual_exit))
        .route("/api/track/pool/{tid}", delete(remove))
        .route("/api/track/pool", delete(batch_remove))
}

const TERMINAL_STATUSES: [&str; 2] = ["exited", "expired"];
pub const KELLY_MAX_PCT: f64 = 0.30;

fn round_to(x: f64, digits: i32) -> f64 {
    support::py_round(x, digits)
}
fn rf(row: &RowMap, k: &str) -> Option<f64> {
    match row.get(k) {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

// ---------------------------------------------------------------- Kelly
pub fn score_to_win_rate(entry_score: f64) -> f64 {
    if entry_score <= 50.0 {
        return 0.30;
    }
    if entry_score >= 100.0 {
        return 0.65;
    }
    0.30 + (entry_score - 50.0) / 50.0 * 0.35
}

pub fn kelly_fraction(
    entry_price: f64,
    entry_stop: f64,
    target_price: f64,
    win_rate: f64,
) -> Value {
    let risk = entry_price - entry_stop;
    let reward = target_price - entry_price;
    if risk <= 0.0 || reward <= 0.0 {
        return json!({
            "kelly_full": 0.0, "kelly_half": 0.0, "position_pct": 0.0,
            "win_rate": round_to(win_rate, 3), "odds_ratio": 0.0,
            "risk_pct": 0.0, "reward_pct": 0.0, "reason": "risk_or_reward_invalid",
        });
    }
    let b = reward / risk;
    let p = win_rate;
    let q = 1.0 - p;
    let f_full = (b * p - q) / b;
    let f_half = f_full / 2.0;
    let risk_pct = round_to(risk / entry_price * 100.0, 2);
    let reward_pct = round_to(reward / entry_price * 100.0, 2);
    if f_full <= 0.0 {
        return json!({
            "kelly_full": round_to(f_full, 4), "kelly_half": round_to(f_half, 4),
            "position_pct": 0.0, "win_rate": round_to(p, 3), "odds_ratio": round_to(b, 2),
            "risk_pct": risk_pct, "reward_pct": reward_pct, "reason": "no_edge",
        });
    }
    let position = f_half.min(KELLY_MAX_PCT);
    let reason = if f_half > KELLY_MAX_PCT {
        "half_kelly_capped"
    } else {
        "half_kelly"
    };
    json!({
        "kelly_full": round_to(f_full, 4), "kelly_half": round_to(f_half, 4),
        "position_pct": round_to(position, 4), "win_rate": round_to(p, 3),
        "odds_ratio": round_to(b, 2), "risk_pct": risk_pct, "reward_pct": reward_pct,
        "reason": reason,
    })
}

fn attach_kelly(rows: Vec<RowMap>) -> Vec<RowMap> {
    rows.into_iter()
        .map(|mut r| {
            let status = r.get("status").and_then(Value::as_str).unwrap_or("");
            let entry = rf(&r, "entry_price");
            let stop = rf(&r, "entry_stop");
            if status == "ready"
                && entry.is_some()
                && stop.is_some()
                && rf(&r, "entry_score").is_some()
            {
                let entry = entry.unwrap_or(0.0);
                let stop = stop.unwrap_or(0.0);
                let zt = rf(&r, "zt_close").unwrap_or(entry);
                let risk = entry - stop;
                let target = zt.max(entry + risk * 2.0);
                let p = score_to_win_rate(rf(&r, "entry_score").unwrap_or(0.0));
                r.insert("kelly".into(), kelly_fraction(entry, stop, target, p));
            } else if status == "entered" && entry.is_some() && stop.is_some() {
                let entry = entry.unwrap_or(0.0);
                let stop = stop.unwrap_or(0.0);
                let zt = rf(&r, "zt_close").unwrap_or(entry);
                let risk = entry - stop;
                let target = zt.max(entry + risk * 2.0);
                let p = score_to_win_rate(rf(&r, "entry_score").unwrap_or(60.0));
                r.insert("kelly".into(), kelly_fraction(entry, stop, target, p));
                let latest = rf(&r, "latest_close");
                let pnl = match latest {
                    Some(l) if entry > 0.0 => Some(round_to((l / entry - 1.0) * 100.0, 2)),
                    _ => None,
                };
                r.insert(
                    "pnl_pct".into(),
                    pnl.map(Value::from).unwrap_or(Value::Null),
                );
            } else {
                r.insert("kelly".into(), Value::Null);
                r.insert("pnl_pct".into(), Value::Null);
            }
            r
        })
        .collect()
}

// ---------------------------------------------------------------- 数据访问
#[derive(Debug, Deserialize)]
pub(crate) struct TrackFilter {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    min_days: Option<i64>,
    #[serde(default)]
    max_days: Option<i64>,
    #[serde(default)]
    industry: Option<String>,
    #[serde(default = "sort_default")]
    sort_by: String,
    #[serde(default = "dir_default")]
    sort_dir: String,
    #[serde(default = "view_default")]
    view: String,
}
fn sort_default() -> String {
    "entry_score".into()
}
fn dir_default() -> String {
    "desc".into()
}
fn view_default() -> String {
    "todo".into()
}

impl Default for TrackFilter {
    fn default() -> Self {
        Self {
            status: None,
            min_days: None,
            max_days: None,
            industry: None,
            sort_by: sort_default(),
            sort_dir: dir_default(),
            view: view_default(),
        }
    }
}

pub(crate) async fn get_track_pool(state: &AppState, f: &TrackFilter) -> AppResult<Vec<RowMap>> {
    let mut clauses: Vec<String> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    let status = f.status.as_deref().unwrap_or("");
    if !TERMINAL_STATUSES.contains(&status) {
        clauses.push("status NOT IN ('exited','expired')".into());
    }
    if !status.is_empty() {
        clauses.push("status = ?".into());
        binds.push(DbVal::text(status));
    }
    if let Some(v) = f.min_days {
        clauses.push("days_since_zt >= ?".into());
        binds.push(DbVal::Int(v));
    }
    if let Some(v) = f.max_days {
        clauses.push("days_since_zt <= ?".into());
        binds.push(DbVal::Int(v));
    }
    if let Some(ind) = f.industry.as_deref().filter(|x| !x.is_empty()) {
        clauses.push("zt_industry = ?".into());
        binds.push(DbVal::text(ind));
    }
    if f.view == "todo" && status.is_empty() {
        clauses.push(
            "(status='ready' OR (status='pulling_back' AND support_low>0 AND latest_close<=support_low*1.05) \
             OR (status='watching' AND days_since_zt<=1))"
                .into(),
        );
    }
    clauses.push(crate::codes::non_bj_sql_condition("code"));
    let where_ = format!(" WHERE {}", clauses.join(" AND "));
    let allowed = [
        "entry_score",
        "pull_pct",
        "vol_ratio",
        "days_since_zt",
        "zt_amount",
        "zt_consecutive",
        "created_at",
        "zt_date",
    ];
    let col = if allowed.contains(&f.sort_by.as_str()) {
        f.sort_by.as_str()
    } else {
        "entry_score"
    };
    let dir = if f.sort_dir == "desc" { "DESC" } else { "ASC" };
    db::fetch_all(
        &state.db,
        &format!("SELECT * FROM track_pool{where_} ORDER BY {col} {dir}, id DESC"),
        &binds,
    )
    .await
}

fn track_filter_sig(f: &TrackFilter) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        f.status.as_deref().unwrap_or(""),
        f.min_days.map(|v| v.to_string()).unwrap_or_default(),
        f.max_days.map(|v| v.to_string()).unwrap_or_default(),
        f.industry.as_deref().unwrap_or(""),
        f.sort_by,
        f.sort_dir,
        f.view
    )
}

async fn track_pool_bytes(state: &AppState, f: &TrackFilter) -> AppResult<bytes::Bytes> {
    let row = db::fetch_one(
        &state.db,
        "SELECT COUNT(*) AS n, COALESCE(MAX(updated_at), '') AS u, \
         COALESCE(MAX(id), 0) AS m FROM track_pool",
        &[],
    )
    .await
    .unwrap_or(None);
    let n = row
        .as_ref()
        .and_then(|r| r.get("n"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let u = row
        .as_ref()
        .and_then(|r| r.get("u"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let m = row
        .as_ref()
        .and_then(|r| r.get("m"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let raw = track_filter_sig(f);
    let digest = format!("{:x}", md5::compute(raw.as_bytes()));
    let key = format!("api:track/pool:{}:{n}:{m}:{u}", &digest[..12]);
    state
        .cache
        .local_bytes(&key, 10, || async {
            let rows = get_track_pool(state, f).await?;
            let v = json!({"code": 0, "message": "ok", "data": {"pool": attach_kelly(rows)}});
            let raw = serde_json::to_vec(&v).map_err(|e| AppError::Other(e.to_string()))?;
            Ok(bytes::Bytes::from(raw))
        })
        .await
}

fn bytes_response(b: bytes::Bytes) -> Response {
    Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(b))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

async fn get_track_by_id(state: &AppState, tid: i64) -> AppResult<Option<RowMap>> {
    let row = db::fetch_one(
        &state.db,
        "SELECT * FROM track_pool WHERE id = ?",
        &[DbVal::Int(tid)],
    )
    .await?;
    Ok(row.filter(|r| {
        !r.get("code")
            .map(crate::codes::is_bj_value)
            .unwrap_or(false)
    }))
}

async fn get_track_daily(state: &AppState, tid: i64) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM track_daily WHERE track_id = ? ORDER BY date",
        &[DbVal::Int(tid)],
    )
    .await
}

async fn track_summary(state: &AppState, days: i64) -> AppResult<Value> {
    let w = format!(
        "days_since_zt <= ? AND {}",
        crate::codes::non_bj_sql_condition("code")
    );
    let binds = [DbVal::Int(days)];
    let count_where = |extra: &str| format!("SELECT COUNT(*) FROM track_pool WHERE {w}{extra}");
    let total = db::count(&state.db, &count_where(""), &binds).await?;
    let mut per = Map::new();
    for (key, sql_status) in [
        ("watching", "watching"),
        ("pulling_back", "pulling_back"),
        ("ready", "ready"),
        ("entered", "entered"),
        ("exited", "exited"),
        ("expired", "expired"),
    ] {
        let n = db::count(
            &state.db,
            &count_where(&format!(" AND status='{sql_status}'")),
            &binds,
        )
        .await?;
        per.insert(key.to_string(), json!(n));
    }
    let avg_pull = db::fetch_scalar_f64(
        &state.db,
        &format!(
            "SELECT AVG(pull_pct) FROM track_pool WHERE {w} AND status IN ('pulling_back','ready')"
        ),
        &binds,
    )
    .await?;
    let confirmed = db::count(
        &state.db,
        &count_where(" AND status IN ('entered','exited')"),
        &binds,
    )
    .await?;
    let wins = db::count(
        &state.db,
        &count_where(" AND status='exited' AND exit_reason IN ('take_profit','trailing_stop')"),
        &binds,
    )
    .await?;
    let avg_score = db::fetch_scalar_f64(
        &state.db,
        &format!("SELECT AVG(entry_score) FROM track_pool WHERE {w} AND status='ready' AND entry_score IS NOT NULL"),
        &binds,
    )
    .await?;
    let mut out = Map::new();
    out.insert("total".into(), json!(total));
    for (k, v) in per {
        out.insert(k, v);
    }
    out.insert(
        "avg_pull_pct".into(),
        avg_pull.map(Value::from).unwrap_or(Value::Null),
    );
    out.insert(
        "hit_rate".into(),
        if confirmed > 0 {
            json!(round_to(wins as f64 / confirmed as f64 * 100.0, 1))
        } else {
            Value::Null
        },
    );
    out.insert(
        "avg_entry_score".into(),
        avg_score
            .map(|x| json!(round_to(x, 1)))
            .unwrap_or(Value::Null),
    );
    out.insert("window_days".into(), json!(days));
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------- 路由
async fn get_pool(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(f): ApiQuery<TrackFilter>,
) -> AppResult<Response> {
    user.require_perm("data:write")?;
    Ok(bytes_response(track_pool_bytes(&state, &f).await?))
}

async fn get_detail(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(tid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let Some(t) = get_track_by_id(&state, tid).await? else {
        return Err(AppError::not_found("跟踪记录不存在"));
    };
    let daily = get_track_daily(&state, tid).await?;
    let t = attach_kelly(vec![t]).pop().unwrap_or_default();
    Ok(success(json!({"track": t, "daily": daily})))
}

async fn get_ready(State(state): State<AppState>, user: AuthUser) -> AppResult<Response> {
    user.require_perm("data:write")?;
    let f = TrackFilter {
        status: Some("ready".into()),
        sort_by: "entry_score".into(),
        sort_dir: "desc".into(),
        ..Default::default()
    };
    Ok(bytes_response(track_pool_bytes(&state, &f).await?))
}

async fn summary(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    Ok(success(track_summary(&state, 7).await?))
}

async fn refresh_task(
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

async fn refresh(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let tid = engine::submit_refresh(&state, CATCH_UP_LOOKBACK)?;
    Ok(success(json!({"task_id": tid, "status": "running"})))
}

#[derive(Deserialize)]
struct TrackAddRequest {
    code: String,
    zt_date: String,
}

async fn add(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(req): ApiJson<TrackAddRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    if crate::codes::is_bj_code(&req.code) {
        return Err(AppError::bad_request(crate::codes::BJ_REJECT));
    }
    let Some(tid) = engine::add_manual(&state, &req.code, &req.zt_date).await? else {
        return Err(AppError::bad_request("添加失败：已存在或数据不足"));
    };
    Ok(success(json!({"status": "ok", "id": tid})))
}

async fn pool_from_date(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(date): ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let n = engine::pool_from_limit_up(&state, &date).await?;
    Ok(success(json!({"status": "ok", "added": n})))
}

#[derive(Deserialize)]
struct CatchUpQuery {
    #[serde(default)]
    start: Option<String>,
    #[serde(default)]
    end: Option<String>,
    #[serde(default = "catch_up_lookback")]
    lookback: i64,
}
fn catch_up_lookback() -> i64 {
    CATCH_UP_LOOKBACK
}

async fn catch_up(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<CatchUpQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let tid = engine::submit_catch_up(&state, q.start, q.end, q.lookback)?;
    Ok(success(json!({"task_id": tid, "status": "running"})))
}

#[derive(Deserialize)]
struct PurgeQuery {
    #[serde(default)]
    dry_run: Option<String>,
    #[serde(default = "default_max_track_days")]
    days: i64,
}
fn default_max_track_days() -> i64 {
    MAX_TRACK_DAYS
}

async fn purge(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<PurgeQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    // Python `dry_run: bool = Query(True)`：接受大小写不敏感的 true/false/1/0/on/off/yes/no
    let dry_run =
        crate::extract::pydantic_bool_opt("dry_run", q.dry_run.as_deref())?.unwrap_or(true);
    Ok(success(
        repository::purge_track_dead(&state, q.days, dry_run).await?,
    ))
}

// ---------------------------------------------------------------- 写操作
async fn update_track(state: &AppState, tid: i64, fields: &[(&str, DbVal)]) -> AppResult<()> {
    const ALLOWED: [&str; 4] = ["status", "meta_json", "exit_reason", "exit_date"];
    let mut sets: Vec<String> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    for (k, v) in fields {
        if !ALLOWED.contains(k) {
            continue;
        }
        sets.push(format!("{k} = ?"));
        binds.push(v.clone());
    }
    if sets.is_empty() {
        return Ok(());
    }
    sets.push("updated_at = ?".into());
    binds.push(DbVal::text(
        crate::time::now_cn()
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string(),
    ));
    binds.push(DbVal::Int(tid));
    db::execute(
        &state.db,
        &format!("UPDATE track_pool SET {} WHERE id = ?", sets.join(", ")),
        &binds,
    )
    .await?;
    Ok(())
}

fn merge_meta(existing: Option<&str>, extra: &[(&str, Value)]) -> String {
    let mut base: Map<String, Value> = existing
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    for (k, v) in extra {
        base.insert((*k).to_string(), v.clone());
    }
    Value::Object(base).to_string()
}

async fn confirm_entry(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(tid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let Some(t) = get_track_by_id(&state, tid).await? else {
        return Err(AppError::not_found("跟踪记录不存在"));
    };
    if t.get("status").and_then(Value::as_str) != Some("ready") {
        return Err(AppError::bad_request("只有 ready 状态的股票才能确认入场"));
    }
    let entry = t.get("entry_price").cloned().unwrap_or(Value::Null);
    let stop = t.get("entry_stop").cloned().unwrap_or(Value::Null);
    let meta = merge_meta(
        t.get("meta_json").and_then(Value::as_str),
        &[
            (
                "entered_at",
                Value::from(
                    crate::time::now_cn()
                        .format("%Y-%m-%dT%H:%M:%S")
                        .to_string(),
                ),
            ),
            ("entered_price", entry.clone()),
            ("entered_stop", stop),
            (
                "entered_raw",
                t.get("entry_raw").cloned().unwrap_or(Value::Null),
            ),
            (
                "entered_stop_raw",
                t.get("entry_stop_raw").cloned().unwrap_or(Value::Null),
            ),
            ("peak_price", entry),
            ("trailing_active", Value::Bool(false)),
        ],
    );
    update_track(
        &state,
        tid,
        &[
            ("status", DbVal::text("entered")),
            ("meta_json", DbVal::Text(meta)),
        ],
    )
    .await?;
    Ok(success(json!({"status": "ok"})))
}

async fn manual_exit(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(tid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let Some(t) = get_track_by_id(&state, tid).await? else {
        return Err(AppError::not_found("跟踪记录不存在"));
    };
    if t.get("status").and_then(Value::as_str) != Some("entered") {
        return Err(AppError::bad_request("只有 entered 状态的股票才能手动退出"));
    }
    let meta = merge_meta(
        t.get("meta_json").and_then(Value::as_str),
        &[
            ("exit_type", Value::from("manual")),
            (
                "exit_price",
                t.get("latest_close").cloned().unwrap_or(Value::Null),
            ),
            (
                "exit_raw",
                t.get("latest_raw").cloned().unwrap_or(Value::Null),
            ),
        ],
    );
    update_track(
        &state,
        tid,
        &[
            ("status", DbVal::text("exited")),
            ("exit_reason", DbVal::text("manual_exit")),
            ("exit_date", DbVal::text(crate::time::today_ymd())),
            ("meta_json", DbVal::Text(meta)),
        ],
    )
    .await?;
    Ok(success(json!({"status": "ok"})))
}

/// 单条删除：与源一致，标记 `exited/manual`（由清理任务硬删除）。
async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(tid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    if get_track_by_id(&state, tid).await?.is_none() {
        return Err(AppError::not_found("跟踪记录不存在"));
    }
    update_track(
        &state,
        tid,
        &[
            ("status", DbVal::text("exited")),
            ("exit_reason", DbVal::text("manual")),
            ("exit_date", DbVal::text(crate::time::today_ymd())),
        ],
    )
    .await?;
    Ok(success(json!({"status": "ok"})))
}

#[derive(Debug, Deserialize)]
struct BatchRemoveRequest {
    ids: Vec<i64>,
}

async fn batch_remove(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<BatchRemoveRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    if body.ids.is_empty() {
        return Err(AppError::unprocessable(
            "ids: List should have at least 1 item after validation, not 0",
        ));
    }
    let today = crate::time::today_ymd();
    let mut removed = 0;
    for tid in body.ids {
        if get_track_by_id(&state, tid).await?.is_some() {
            update_track(
                &state,
                tid,
                &[
                    ("status", DbVal::text("exited")),
                    ("exit_reason", DbVal::text("manual")),
                    ("exit_date", DbVal::text(&today)),
                ],
            )
            .await?;
            removed += 1;
        }
    }
    Ok(success(json!({"status": "ok", "removed": removed})))
}

async fn backtest_stats(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let exited = db::fetch_all(
        &state.db,
        "SELECT * FROM track_pool WHERE status = 'exited'",
        &[],
    )
    .await?;
    let total = exited.len();
    if total == 0 {
        return Ok(success(
            json!({"total": 0, "win_rate": null, "avg_pnl_pct": null, "exit_reasons": {}}),
        ));
    }
    let mut reasons: Map<String, Value> = Map::new();
    let mut pnl_list: Vec<f64> = Vec::new();
    let mut win_count = 0;
    for r in &exited {
        let reason = r
            .get("exit_reason")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let c = reasons.get(&reason).and_then(Value::as_i64).unwrap_or(0);
        reasons.insert(reason, json!(c + 1));
        let meta: Map<String, Value> = r
            .get("meta_json")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let entry_price = meta
            .get("entered_price")
            .and_then(Value::as_f64)
            .or_else(|| rf(r, "entry_price"))
            .unwrap_or(0.0);
        let exit_price = meta
            .get("exit_price")
            .and_then(Value::as_f64)
            .or_else(|| rf(r, "latest_close"))
            .unwrap_or(0.0);
        if entry_price > 0.0 && exit_price > 0.0 {
            let pnl = (exit_price / entry_price - 1.0) * 100.0;
            pnl_list.push(pnl);
            if pnl > 0.0 {
                win_count += 1;
            }
        }
    }
    let n = pnl_list.len();
    Ok(success(json!({
        "total": total,
        "win_rate": if n > 0 { json!(round_to(win_count as f64 / n as f64 * 100.0, 1)) } else { Value::Null },
        "avg_pnl_pct": if n > 0 { json!(round_to(pnl_list.iter().sum::<f64>() / n as f64, 2)) } else { Value::Null },
        "exit_reasons": reasons,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_rate_curve() {
        assert_eq!(score_to_win_rate(50.0), 0.30);
        assert_eq!(score_to_win_rate(100.0), 0.65);
        assert!((score_to_win_rate(75.0) - 0.475).abs() < 1e-9);
    }

    #[test]
    fn kelly_invalid_and_capped() {
        let v = kelly_fraction(10.0, 10.0, 12.0, 0.5);
        assert_eq!(v["reason"], "risk_or_reward_invalid");
        let v = kelly_fraction(10.0, 9.5, 20.0, 0.9);
        assert_eq!(v["reason"], "half_kelly_capped");
        assert_eq!(v["position_pct"], 0.3);
    }

    #[test]
    fn kelly_no_edge() {
        let v = kelly_fraction(10.0, 9.0, 10.5, 0.3);
        assert_eq!(v["reason"], "no_edge");
        assert_eq!(v["position_pct"], 0.0);
    }
}
