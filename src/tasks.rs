//! 进程内后台任务池（对齐原 `app/tasks.py`）：
//! 提交耗时任务后立即返回 task_id，前端轮询取结果。结果保留 2 小时惰性清理。
use std::future::Future;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use serde_json::{json, Value};

use crate::error::AppError;

const TTL_SEC: f64 = 7200.0;

#[derive(Clone)]
pub struct TaskManager {
    tasks: Arc<DashMap<String, TaskEntry>>,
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

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskManager {
    pub fn new() -> Self {
        Self {
            tasks: Arc::new(DashMap::new()),
        }
    }

    fn prune(&self, now: f64) {
        let expired: Vec<String> = self
            .tasks
            .iter()
            .filter(|kv| {
                kv.value()
                    .finished
                    .map(|f| now - f > TTL_SEC)
                    .unwrap_or(false)
            })
            .map(|kv| kv.key().clone())
            .collect();
        for k in expired {
            self.tasks.remove(&k);
        }
    }

    /// 提交异步任务，返回 task_id。
    /// `f` 输出 `Result<Value, AppError>`；错误消息写入 `error`（HTTPException 文本或截断 500 字符）。
    pub fn submit<F, Fut>(&self, f: F) -> String
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value, AppError>> + Send + 'static,
    {
        let tid = new_id();
        let now = now_secs();
        self.prune(now);
        self.tasks.insert(
            tid.clone(),
            TaskEntry {
                status: "running".to_string(),
                result: None,
                error: None,
                started: now,
                finished: None,
            },
        );
        let tasks = self.tasks.clone();
        let id2 = tid.clone();
        tokio::spawn(async move {
            let out = f().await;
            let finished = now_secs();
            if let Some(mut e) = tasks.get_mut(&id2) {
                match out {
                    Ok(result) => {
                        e.result = Some(result);
                        e.status = "done".to_string();
                    }
                    Err(err) => {
                        let msg = err.message();
                        let text: String = msg.chars().take(500).collect();
                        tracing::warn!("task {id2} 异常：{text}");
                        e.error = Some(text);
                        e.status = "error".to_string();
                    }
                }
                e.finished = Some(finished);
            }
        });
        tid
    }

    /// 查询任务（对应 Python tasks.get）
    pub fn get(&self, tid: &str) -> Option<Value> {
        let e = self.tasks.get(tid)?;
        let entry = e.clone();
        drop(e);
        Some(json!({
            "status": entry.status,
            "result": entry.result,
            "error": entry.error,
            "started": entry.started,
            "finished": entry.finished,
        }))
    }

    /// 任意任务存活于表中（含已结束）
    pub fn contains(&self, tid: &str) -> bool {
        self.tasks.contains_key(tid)
    }

    pub fn remove(&self, tid: &str) {
        self.tasks.remove(tid);
    }

    /// 运行中任务数（调试用）
    pub fn running_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|kv| kv.value().status == "running")
            .count()
    }
}
