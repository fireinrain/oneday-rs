//! 国家队后台任务（对齐 `app/routers/nationaltm.py` 的 `_sync_jobs` / `_job_seq` / `_running_job`）。
//!
//! 全局互斥：同一时间仅允许一个 nt 后台任务运行（nt2 系列任务会并发写同一批表）。
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{LazyLock, Mutex};

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::error::AppResult;
use crate::extract::{ApiPath, ApiQuery};
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;

use super::engine::run_analysis;
use super::fetch::{generate_test_data, sync_all, sync_incremental};
use super::fix_stock::run_repair;
use super::history_trace::run_history_trace;

static JOBS: LazyLock<Mutex<HashMap<String, Map<String, Value>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static JOB_SEQ: AtomicI64 = AtomicI64::new(0);

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/nt/sync", post(sync_full))
        .route("/api/nt/sync-incremental", post(sync_incremental_route))
        .route("/api/nt/sync-status/{job_id}", get(sync_status))
        .route("/api/nt/sync-test-data", post(sync_test_data))
        .route("/api/nt/history-trace", post(history_trace))
        .route("/api/nt/repair", post(repair))
        .route("/api/nt/reanalyze", post(reanalyze))
}

fn now_iso() -> String {
    crate::time::now_cn().to_rfc3339_opts(chrono::SecondsFormat::Micros, false)
}

fn running_job() -> Option<(String, Value)> {
    let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    for (jid, job) in jobs.iter() {
        if job.get("status").and_then(Value::as_str) == Some("running") {
            return Some((jid.clone(), Value::Object(job.clone())));
        }
    }
    None
}

type JobFuture = Pin<Box<dyn Future<Output = AppResult<Value>> + Send>>;
type JobFn = Box<dyn FnOnce(AppState) -> JobFuture + Send>;

/// Python `datetime.now(_CN).isoformat()` 的等价
fn reuse_response(jid: &str, job: Value, mode: Option<&str>) -> Value {
    let mut m = Map::new();
    m.insert("job_id".into(), Value::from(jid));
    m.insert("status".into(), Value::from("running"));
    m.insert("reused".into(), Value::Bool(true));
    if let Some(md) = mode {
        m.insert("mode".into(), Value::from(md));
    }
    m.insert(
        "message".into(),
        Value::from("已有国家队任务运行中，请等待完成后再试"),
    );
    m.insert("running_job".into(), job);
    Value::Object(m)
}

/// 启动一个 nt 后台任务（若已有运行中的任务则复用并返回 reused 响应）。
fn start_job(state: &AppState, kind: &'static str, mode: Option<&str>, f: JobFn) -> Value {
    if let Some((jid, job)) = running_job() {
        return reuse_response(&jid, job, mode);
    }
    let started = now_iso();
    let job_id = {
        let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        // 锁内二次检查，避免竞态创建重复任务
        for (jid, job) in jobs.iter() {
            if job.get("status").and_then(Value::as_str) == Some("running") {
                return reuse_response(jid, Value::Object(job.clone()), mode);
            }
        }
        let seq = JOB_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let job_id = format!("nt{seq}");
        let mut job = Map::new();
        job.insert("status".into(), Value::from("running"));
        job.insert("started_at".into(), Value::from(started.clone()));
        job.insert("kind".into(), Value::from(kind));
        if let Some(md) = mode {
            job.insert("mode".into(), Value::from(md));
        }
        jobs.insert(job_id.clone(), job);
        job_id
    };

    let state2 = state.clone();
    let jid = job_id.clone();
    let mode_owned = mode.map(str::to_string);
    tokio::spawn(async move {
        let out = f(state2).await;
        let finished = now_iso();
        let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        let mut job = Map::new();
        job.insert("kind".into(), Value::from(kind));
        job.insert("started_at".into(), Value::from(started));
        job.insert("finished_at".into(), Value::from(finished));
        if let Some(md) = mode_owned {
            job.insert("mode".into(), Value::from(md));
        }
        match out {
            Ok(result) => {
                job.insert("status".into(), Value::from("done"));
                job.insert("result".into(), result);
                job.insert("error".into(), Value::Null);
            }
            Err(e) => {
                let msg: String = e.message().chars().take(500).collect();
                tracing::error!("国家队后台任务失败 kind={kind}: {msg}");
                job.insert("status".into(), Value::from("error"));
                job.insert("result".into(), Value::Null);
                job.insert("error".into(), Value::from(msg));
            }
        }
        jobs.insert(jid, job);
    });

    let mut resp = Map::new();
    resp.insert("job_id".into(), Value::from(job_id));
    resp.insert("status".into(), Value::from("running"));
    if let Some(md) = mode {
        resp.insert("mode".into(), Value::from(md));
    }
    Value::Object(resp)
}

async fn sync_full(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let resp = start_job(
        &state,
        "sync",
        None,
        Box::new(move |s| Box::pin(async move { sync_all(&s).await })),
    );
    Ok(success(resp))
}

async fn sync_incremental_route(
    State(state): State<AppState>,
    user: AuthUser,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let resp = start_job(
        &state,
        "sync-incremental",
        None,
        Box::new(move |s| Box::pin(async move { sync_incremental(&s).await })),
    );
    Ok(success(resp))
}

async fn sync_status(
    State(_state): State<AppState>,
    ApiPath(job_id): ApiPath<String>,
) -> AppResult<Json<Value>> {
    let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    match jobs.get(&job_id) {
        Some(j) => Ok(success(Value::Object(j.clone()))),
        None => Ok(success(json!({"status": "not_found"}))),
    }
}

async fn sync_test_data(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let result = generate_test_data(&state).await?;
    Ok(success(result))
}

#[derive(Deserialize)]
struct HistoryTraceQuery {
    #[serde(default = "default_mode")]
    mode: String,
}
fn default_mode() -> String {
    "incremental".into()
}

async fn history_trace(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<HistoryTraceQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let mode = q.mode.clone();
    let mode2 = q.mode.clone();
    let resp = start_job(
        &state,
        "history-trace",
        Some(&mode),
        Box::new(move |s| Box::pin(async move { run_history_trace(&s, &mode2).await })),
    );
    Ok(success(resp))
}

async fn repair(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let resp = start_job(
        &state,
        "repair",
        None,
        Box::new(move |s| Box::pin(async move { run_repair(&s).await })),
    );
    Ok(success(resp))
}

async fn reanalyze(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let resp = start_job(
        &state,
        "reanalyze",
        None,
        Box::new(move |s| Box::pin(async move { run_analysis(&s).await })),
    );
    Ok(success(resp))
}
