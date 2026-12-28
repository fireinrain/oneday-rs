//! 有界后台任务池（对齐 `app/tasks.py`）：
//! 固定 Worker + 有界队列、queued→running→done/error、超时、错误脱敏、
//! TTL/最大保留数清理、优雅关闭取消未完成任务。
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::sync::Notify;

use crate::error::AppError;

const DEFAULT_WORKERS: usize = 4;
const DEFAULT_QUEUE_SIZE: usize = 64;
const DEFAULT_TASK_TIMEOUT_SEC: f64 = 7200.0;
const DEFAULT_SHUTDOWN_GRACE_SEC: f64 = 5.0;
const DEFAULT_TTL_SEC: f64 = 7200.0;
const DEFAULT_MAX_RETAINED_TASKS: usize = 1000;

type BoxFut = Pin<Box<dyn Future<Output = Result<Value, AppError>> + Send>>;
type Job = Box<dyn FnOnce() -> BoxFut + Send>;

#[derive(Clone)]
pub struct TaskManager {
    inner: Arc<Inner>,
}

struct Inner {
    state: Mutex<State>,
    notify: Notify,
}

struct State {
    tasks: HashMap<String, TaskEntry>,
    queue: VecDeque<(String, Job)>,
    workers: usize,
    queue_size: usize,
    task_timeout: f64,
    shutdown_grace: f64,
    result_ttl: f64,
    max_retained: usize,
    accepting: bool,
    closed: bool,
    pending: usize,
    started: bool,
}

#[derive(Clone)]
struct TaskEntry {
    status: String,
    result: Option<Value>,
    error: Option<String>,
    started: f64,
    finished: Option<f64>,
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn new_id() -> String {
    let n: u64 = rand::random();
    let m: u64 = rand::random();
    format!("{:08x}{:08x}", (n >> 32) as u32, (m >> 32) as u32)
}

fn env_num_f64(key: &str, default: f64) -> f64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(default)
}

fn env_num_usize(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map(|v| v as usize)
        .unwrap_or(default)
}

/// 对错误文本脱敏（密码/令牌/API Key/Authorization/DSN 凭证等）并截断 500 字符。
pub fn sanitize_error_text(text: &str) -> String {
    let mut s = text.to_string();
    // URL 内凭证 user:pass@
    let re_cred =
        regex::Regex::new(r"([a-zA-Z][a-zA-Z0-9+.-]*://)([^/\s:@]+):([^/\s@]+)@").unwrap();
    s = re_cred.replace_all(&s, "${1}***:***@").into_owned();
    let re_user = regex::Regex::new(r"([a-zA-Z][a-zA-Z0-9+.-]*://)([^/\s:@]+)@").unwrap();
    s = re_user.replace_all(&s, "${1}***@").into_owned();
    let re_auth = regex::Regex::new(
        r#"(?i)\b(authorization)\b\s*[:=]\s*(?:bearer\s+)?(\"[^\"]*\"|'[^']*'|[^\s,;]+)"#,
    )
    .unwrap();
    s = re_auth.replace_all(&s, "${1}=***").into_owned();
    let re_kv = regex::Regex::new(r#"(?i)[\"']?\b(password|passwd|pwd|secret|token|api[_-]?key|access[_-]?token|refresh[_-]?token|cookie|credential|dsn)\b[\"']?\s*[:=]\s*(\"[^\"]*\"|'[^']*'|[^\s,;]+)"#).unwrap();
    s = re_kv.replace_all(&s, "${1}=***").into_owned();
    let re_bearer = regex::Regex::new(r"(?i)\b(bearer)\s+[A-Za-z0-9._~+/=-]+").unwrap();
    s = re_bearer.replace_all(&s, "${1} ***").into_owned();
    s.chars().take(500).collect()
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskManager {
    pub fn new() -> Self {
        Self::construct(
            env_num_usize("TASKS_WORKERS", DEFAULT_WORKERS),
            env_num_usize("TASKS_QUEUE_SIZE", DEFAULT_QUEUE_SIZE),
            env_num_f64("TASKS_TASK_TIMEOUT_SEC", DEFAULT_TASK_TIMEOUT_SEC),
            env_num_f64("TASKS_SHUTDOWN_GRACE_SEC", DEFAULT_SHUTDOWN_GRACE_SEC),
            env_num_f64("TASKS_RESULT_TTL_SEC", DEFAULT_TTL_SEC),
            env_num_usize("TASKS_MAX_RETAINED", DEFAULT_MAX_RETAINED_TASKS),
        )
    }

    /// 对齐 Python 配置优先级：环境变量 TASKS_* > config.toml [tasks] > 默认值。
    pub fn from_config(cfg: &crate::config::Config) -> Self {
        let workers = env_num_usize("TASKS_WORKERS", cfg.tasks_workers);
        let queue_size = env_num_usize("TASKS_QUEUE_SIZE", cfg.tasks_queue_size);
        let task_timeout = env_num_f64("TASKS_TASK_TIMEOUT_SEC", cfg.tasks_task_timeout_sec);
        let shutdown_grace = env_num_f64("TASKS_SHUTDOWN_GRACE_SEC", cfg.tasks_shutdown_grace_sec);
        let result_ttl = env_num_f64("TASKS_RESULT_TTL_SEC", cfg.tasks_result_ttl_sec);
        let max_retained = env_num_usize("TASKS_MAX_RETAINED", cfg.tasks_max_retained);
        Self::construct(
            workers,
            queue_size,
            task_timeout,
            shutdown_grace,
            result_ttl,
            max_retained,
        )
    }

    fn construct(
        workers: usize,
        queue_size: usize,
        task_timeout: f64,
        shutdown_grace: f64,
        result_ttl: f64,
        max_retained: usize,
    ) -> Self {
        let workers = workers.max(1);
        let queue_size = queue_size.max(1);
        let task_timeout = task_timeout.max(1.0);
        let shutdown_grace = shutdown_grace.max(0.0);
        let result_ttl = result_ttl.max(1.0);
        let max_retained = max_retained.max(1);
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    tasks: HashMap::new(),
                    queue: VecDeque::new(),
                    workers,
                    queue_size,
                    task_timeout,
                    shutdown_grace,
                    result_ttl,
                    max_retained,
                    accepting: true,
                    closed: false,
                    pending: 0,
                    started: false,
                }),
                notify: Notify::new(),
            }),
        }
    }

    fn prune(st: &mut State, now: f64) {
        let ttl = st.result_ttl;
        st.tasks.retain(|_, v| match v.finished {
            Some(f) => now - f <= ttl,
            None => true,
        });
        if st.tasks.len() <= st.max_retained {
            return;
        }
        let mut terminal: Vec<(f64, String)> = st
            .tasks
            .iter()
            .filter_map(|(k, v)| v.finished.map(|f| (f, k.clone())))
            .collect();
        terminal.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let excess = st.tasks.len().saturating_sub(st.max_retained);
        for (_, k) in terminal.into_iter().take(excess) {
            st.tasks.remove(&k);
        }
    }

    fn ensure_workers(inner: &Arc<Inner>) {
        let (start, workers) = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.started {
                return;
            }
            st.started = true;
            (true, st.workers)
        };
        if start {
            for _ in 0..workers {
                let inner = inner.clone();
                tokio::spawn(async move {
                    worker_loop(inner).await;
                });
            }
        }
    }

    /// 提交异步任务，返回 task_id。队列满 429，已关闭 503。
    pub fn submit<F, Fut>(&self, f: F) -> Result<String, AppError>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value, AppError>> + Send + 'static,
    {
        let tid = new_id();
        let now = now_secs();
        let job: Job = Box::new(move || Box::pin(f()));
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.accepting {
                return Err(AppError::service_unavailable("服务正在关闭，无法提交任务"));
            }
            Self::prune(&mut st, now);
            if st.queue.len() >= st.queue_size {
                return Err(AppError::too_many_requests("任务队列已满，请稍后重试"));
            }
            st.tasks.insert(
                tid.clone(),
                TaskEntry {
                    status: "queued".into(),
                    result: None,
                    error: None,
                    started: now,
                    finished: None,
                },
            );
            st.queue.push_back((tid.clone(), job));
            st.pending += 1;
        }
        Self::ensure_workers(&self.inner);
        self.inner.notify.notify_one();
        Ok(tid)
    }

    pub fn get(&self, tid: &str) -> Option<Value> {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let t = st.tasks.get(tid)?;
        Some(json!({
            "status": t.status,
            "result": t.result,
            "error": t.error,
            "started": t.started,
            "finished": t.finished,
        }))
    }

    pub fn contains(&self, tid: &str) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .contains_key(tid)
    }

    pub fn remove(&self, tid: &str) {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .remove(tid);
    }

    pub fn running_count(&self) -> usize {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .values()
            .filter(|v| v.status == "running")
            .count()
    }

    pub fn pending(&self) -> usize {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
    }

    /// 停止接纳新任务并等待排空；超时后把 queued/running 标为取消并返回 false。
    pub async fn shutdown(&self, timeout: Option<f64>) -> bool {
        let (deadline_secs, grace) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.accepting = false;
            if st.closed {
                return st.pending == 0;
            }
            (
                timeout.unwrap_or(st.shutdown_grace).max(0.0),
                st.shutdown_grace,
            )
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(deadline_secs);
        loop {
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.pending == 0 {
                    st.closed = true;
                    return true;
                }
            }
            let now_i = tokio::time::Instant::now();
            if now_i >= deadline {
                break;
            }
            let _ = tokio::time::timeout(deadline - now_i, self.inner.notify.notified()).await;
        }
        let now = now_secs();
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let _ = grace;
        st.queue.clear();
        let mut dec = 0usize;
        for t in st.tasks.values_mut() {
            if t.status == "queued" || t.status == "running" {
                t.status = "error".into();
                t.error = Some("任务已取消（服务关闭）".into());
                t.finished = Some(now);
                dec += 1;
            }
        }
        st.pending = st.pending.saturating_sub(dec);
        st.closed = true;
        false
    }
}

async fn worker_loop(inner: Arc<Inner>) {
    loop {
        let picked = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut found = None;
            while let Some((tid, job)) = st.queue.pop_front() {
                if st
                    .tasks
                    .get(&tid)
                    .map(|t| t.status == "queued")
                    .unwrap_or(false)
                {
                    if let Some(t) = st.tasks.get_mut(&tid) {
                        t.status = "running".into();
                        t.started = now_secs();
                    }
                    found = Some((tid, job));
                    break;
                }
            }
            found
        };
        let Some((tid, job)) = picked else {
            inner.notify.notified().await;
            continue;
        };
        let task_timeout = inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .task_timeout;
        // 任务 panic 不得杀死 worker：对齐 Python 任务池捕获 BaseException。
        let res = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(async {
            let fut = job();
            tokio::time::timeout(Duration::from_secs_f64(task_timeout), fut).await
        }))
        .await;
        let finished = now_secs();
        {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let still_running = st
                .tasks
                .get(&tid)
                .map(|t| t.status == "running")
                .unwrap_or(false);
            if still_running {
                let (status, result, error) = match res {
                    Ok(Ok(Ok(v))) => ("done".to_string(), Some(v), None),
                    Ok(Ok(Err(e))) => {
                        let text = sanitize_error_text(&e.message());
                        tracing::warn!("task {tid} 异常：{text}");
                        ("error".to_string(), None, Some(text))
                    }
                    Ok(Err(_)) => {
                        let msg = format!("任务超时（{}s）", format_timeout(task_timeout));
                        ("error".to_string(), None, Some(msg))
                    }
                    Err(_) => {
                        tracing::error!("task {tid} panic，worker 继续运行");
                        (
                            "error".to_string(),
                            None,
                            Some("任务异常终止（内部错误）".to_string()),
                        )
                    }
                };
                if let Some(t) = st.tasks.get_mut(&tid) {
                    t.status = status;
                    t.result = result;
                    t.error = error;
                    t.finished = Some(finished);
                }
                st.pending = st.pending.saturating_sub(1);
                TaskManager::prune(&mut st, finished);
            }
        }
        inner.notify.notify_waiters();
    }
}

fn format_timeout(v: f64) -> String {
    if (v.fract()).abs() < 1e-9 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_rules() {
        assert_eq!(
            sanitize_error_text("Authorization: Bearer abc.def"),
            "Authorization=***"
        );
        assert!(sanitize_error_text("password=123456").contains("password=***"));
        assert_eq!(
            sanitize_error_text("mysql://u:p@host/db"),
            "mysql://***:***@host/db"
        );
        assert_eq!(
            sanitize_error_text("http://h/x?token=abc"),
            "http://h/x?token=***"
        );
    }

    #[tokio::test]
    async fn panic_in_task_is_isolated_and_worker_stays_alive() {
        let mgr = TaskManager::new();
        let bad = mgr
            .submit(|| async {
                panic!("boom");
                #[allow(unreachable_code)]
                Ok(Value::Null)
            })
            .unwrap();
        let good = mgr.submit(|| async { Ok(json!({"ok": true})) }).unwrap();
        for _ in 0..200 {
            let b = mgr.get(&bad).map(|v| v["status"].clone());
            let g = mgr.get(&good).map(|v| v["status"].clone());
            if b == Some(json!("error")) && g == Some(json!("done")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let b = mgr.get(&bad).unwrap();
        assert_eq!(b["status"], "error");
        assert_eq!(b["error"], "任务异常终止（内部错误）");
        let g = mgr.get(&good).unwrap();
        assert_eq!(g["status"], "done");
        assert_eq!(g["result"], json!({"ok": true}));
    }

    #[tokio::test]
    async fn from_config_uses_configured_limits() {
        let dir = std::env::temp_dir().join(format!("oneday-tasks-cfg-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let cfg =
            crate::config::Config::for_test(&dir, format!("sqlite:///{}/stock.db", dir.display()));
        let mgr = TaskManager::from_config(&cfg);
        // 仅验证配置构造不 panic 且可提交任务
        let id = mgr.submit(|| async { Ok(json!(1)) }).unwrap();
        assert!(!id.is_empty());
        assert!(mgr.shutdown(Some(0.1)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn queue_limits_and_shutdown() {
        let mgr = TaskManager::new();
        // 占满 queue（测试环境较小，用当前 queue_size）
        let qs = std::env::var("TASKS_QUEUE_SIZE")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_QUEUE_SIZE);
        let mut ids = Vec::new();
        for _ in 0..qs {
            ids.push(mgr.submit(|| async { Ok(json!({"ok": true})) }).unwrap());
        }
        assert!(mgr.submit(|| async { Ok(Value::Null) }).is_err());
        for id in ids {
            for _ in 0..100 {
                if mgr.get(&id).map(|v| v["status"] == "done").unwrap_or(false) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        assert!(mgr.shutdown(Some(1.0)).await);
        let err = mgr.submit(|| async { Ok(Value::Null) }).unwrap_err();
        assert_eq!(err.status(), 503);
    }
}
