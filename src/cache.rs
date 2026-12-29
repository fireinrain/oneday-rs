//! Redis 缓存工具（对齐原 `app/cache.py` 的协议与降级语义）。
//!
//! - Key 格式：`{prefix}:{module}/{func}:{md5(json(kwargs))[:12]}`。
//! - Redis 不可用时直接执行 factory 查库，不反复探活；探活失败进入 30s 冷却期。
//! - 同一 key 并发未命中时用每 key 互斥锁做 single-flight，锁引用计数归零即回收。
//! - 缓存值为完整响应信封 JSON（与 Python 侧缓存内容一致）。
//!
//! 生产要求 Redis `127.0.0.1:6379/0`（与原实现一致）；测试/无 Redis 环境自动降级。
use std::collections::hash_map::DefaultHasher;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use redis::AsyncCommands;
use serde_json::Value;
use tokio::sync::{Mutex, OnceCell};

use crate::error::AppResult;

const RETRY_AFTER: Duration = Duration::from_secs(30);
const DEFAULT_REDIS_URL: &str = "redis://127.0.0.1:6379/0";

/// Redis 地址：环境变量 `REDIS_URL` 覆盖，默认与源 `app/cache.py` 一致。
fn redis_url() -> String {
    std::env::var("REDIS_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_REDIS_URL.to_string())
}

struct KeyLock {
    lock: Mutex<()>,
    refs: AtomicUsize,
}

struct Inner {
    client: OnceCell<tokio::sync::Mutex<Option<redis::aio::ConnectionManager>>>,
    probe_lock: Mutex<()>,
    next_probe_ms: std::sync::atomic::AtomicU64,
    key_locks: Arc<DashMap<String, Arc<KeyLock>>>,
    /// 进程内短 TTL 缓存（Redis 不可用/低延迟场景补充，不替代 Redis 协议）
    local: Arc<DashMap<String, (Instant, bytes::Bytes)>>,
}

#[derive(Clone)]
pub struct AppCache {
    inner: Arc<Inner>,
}

impl Default for AppCache {
    fn default() -> Self {
        Self::new()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct KeyLockGuard {
    map: Arc<DashMap<String, Arc<KeyLock>>>,
    key: String,
    entry: Arc<KeyLock>,
}

impl Drop for KeyLockGuard {
    fn drop(&mut self) {
        self.entry.refs.fetch_sub(1, Ordering::SeqCst);
        if self.entry.refs.load(Ordering::SeqCst) == 0 {
            self.map.remove(&self.key);
        }
    }
}

impl Inner {
    async fn redis(&self) -> Option<redis::aio::ConnectionManager> {
        // 快速路径：已有连接
        if let Some(cell) = self.client.get() {
            let guard = cell.lock().await;
            if let Some(conn) = guard.as_ref() {
                return Some(conn.clone());
            }
        }
        // 冷却期内不重复探活
        if now_ms() < self.next_probe_ms.load(Ordering::SeqCst) {
            return None;
        }
        let _probe = self.probe_lock.lock().await;
        if let Some(cell) = self.client.get() {
            let guard = cell.lock().await;
            if let Some(conn) = guard.as_ref() {
                return Some(conn.clone());
            }
        }
        if now_ms() < self.next_probe_ms.load(Ordering::SeqCst) {
            return None;
        }
        // 先占冷却位再连接：并发请求不会一起冲去 ping
        self.next_probe_ms
            .store(now_ms() + RETRY_AFTER.as_millis() as u64, Ordering::SeqCst);
        let conn = match tokio::time::timeout(Duration::from_secs(2), async {
            let client = redis::Client::open(redis_url())?;
            let mut mgr = client.get_connection_manager().await?;
            let pong: String = redis::cmd("PING").query_async(&mut mgr).await?;
            if pong != "PONG" && pong != "pong" {
                return Err(redis::RedisError::from((
                    redis::ErrorKind::ResponseError,
                    "Unexpected PING response",
                )));
            }
            Ok::<_, redis::RedisError>(mgr)
        })
        .await
        {
            Ok(Ok(mgr)) => mgr,
            Ok(Err(e)) => {
                tracing::warn!(
                    "Redis unavailable, caching disabled: {}",
                    truncate(&e.to_string(), 80)
                );
                return None;
            }
            Err(_) => {
                tracing::warn!("Redis unavailable, caching disabled: connect timeout");
                return None;
            }
        };
        let cell = self.client.get_or_init(|| async { Mutex::new(None) }).await;
        *cell.lock().await = Some(conn.clone());
        tracing::info!("Redis connected");
        Some(conn)
    }

    async fn trip(&self, reason: &str) {
        if let Some(cell) = self.client.get() {
            *cell.lock().await = None;
        }
        self.next_probe_ms
            .store(now_ms() + RETRY_AFTER.as_millis() as u64, Ordering::SeqCst);
        tracing::warn!(
            "Redis 熔断（{}），{}s 内直接查库",
            reason,
            RETRY_AFTER.as_secs()
        );
    }
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

impl AppCache {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                client: OnceCell::new(),
                probe_lock: Mutex::new(()),
                next_probe_ms: std::sync::atomic::AtomicU64::new(0),
                key_locks: Arc::new(DashMap::new()),
                local: Arc::new(DashMap::new()),
            }),
        }
    }

    /// 生成与原 Python `_make_key` 完全一致的缓存 key。
    ///
    /// `namespace` 形如 `api:review`，`func` 形如 `overview`，
    /// 结果：`api:review/overview:<md5(py_json(kwargs))[:12]>`。
    pub fn key(namespace: &str, func: &str, kwargs: &Value) -> String {
        let raw = py_json(kwargs);
        let digest = format!("{:x}", md5::compute(raw.as_bytes()));
        format!("{namespace}/{func}:{}", &digest[..12])
    }

    /// 兼容旧调用：`key_full(prefix, scope, kwargs)`，scope 可含 `/`
    pub fn key_full(prefix: &str, scope: &str, kwargs: &Value) -> String {
        let raw = py_json(kwargs);
        let digest = format!("{:x}", md5::compute(raw.as_bytes()));
        format!("{prefix}:{scope}:{}", &digest[..12])
    }

    async fn lock_for(&self, key: &str) -> KeyLockGuard {
        let entry = {
            let map = &self.inner.key_locks;
            if let Some(e) = map.get(key) {
                e.refs.fetch_add(1, Ordering::SeqCst);
                e.clone()
            } else {
                let new_entry = Arc::new(KeyLock {
                    lock: Mutex::new(()),
                    refs: AtomicUsize::new(1),
                });
                match map.entry(key.to_string()) {
                    dashmap::mapref::entry::Entry::Occupied(o) => {
                        let e = o.get().clone();
                        e.refs.fetch_add(1, Ordering::SeqCst);
                        e
                    }
                    dashmap::mapref::entry::Entry::Vacant(v) => {
                        v.insert(new_entry.clone());
                        new_entry
                    }
                }
            }
        };
        KeyLockGuard {
            map: self.inner.key_locks.clone(),
            key: key.to_string(),
            entry,
        }
    }

    /// 通用缓存读取（与原 `cache_get_or_set` 语义一致）。
    ///
    /// 缓存的值是完整响应信封 JSON。Redis 不可用时直接执行 factory。
    pub async fn cached_value<F, Fut>(&self, key: &str, ttl_secs: u64, factory: F) -> Value
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Value>,
    {
        let redis = self.inner.redis().await;
        let Some(mut conn) = redis else {
            return factory().await;
        };

        match conn.get::<_, Option<String>>(key).await {
            Ok(Some(cached)) => match serde_json::from_str::<Value>(&cached) {
                Ok(v) => return v,
                Err(_) => tracing::warn!("缓存值解析失败，按未命中处理 key={key}"),
            },
            Ok(None) => {}
            Err(e) => {
                self.inner
                    .trip(&format!("get {}", truncate(&e.to_string(), 60)))
                    .await;
                return factory().await;
            }
        }

        // single-flight
        let guard = self.lock_for(key).await;
        let _held = guard.entry.lock.lock().await;
        // 等锁期间可能已被别人填好（重新取连接，连接可能被熔断）
        let mut conn = match self.inner.redis().await {
            Some(c) => c,
            None => {
                drop(_held);
                drop(guard);
                return factory().await;
            }
        };
        match conn.get::<_, Option<String>>(key).await {
            Ok(Some(cached)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&cached) {
                    return v;
                }
            }
            Ok(None) => {}
            Err(e) => {
                self.inner
                    .trip(&format!("get {}", truncate(&e.to_string(), 60)))
                    .await;
                drop(_held);
                drop(guard);
                return factory().await;
            }
        }
        let result = factory().await;
        if let Ok(text) = serde_json::to_string(&result) {
            if let Err(e) = conn.set_ex::<_, _, ()>(key, text, ttl_secs.max(1)).await {
                self.inner
                    .trip(&format!("set {}", truncate(&e.to_string(), 60)))
                    .await;
            }
        }
        result
    }

    /// `@cached` 装饰器等价物：`cached(ns, func, kwargs, ttl, future)`，
    /// future 返回完整响应信封（`{code,message,data}`）。
    pub async fn cached<F, Fut>(
        &self,
        namespace: &str,
        func: &str,
        kwargs: Value,
        ttl_secs: u64,
        factory: F,
    ) -> Value
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Value>,
    {
        let key = Self::key(namespace, func, &kwargs);
        self.cached_value(&key, ttl_secs, factory).await
    }

    /// 与 `cached` 相同，但 factory 返回 `AppResult<Value>`：错误不写缓存并向上传播，
    /// 对应 Python `@cached` 包装端点抛 HTTPException 的行为。
    pub async fn cached_result<F, Fut>(
        &self,
        namespace: &str,
        func: &str,
        kwargs: Value,
        ttl_secs: u64,
        factory: F,
    ) -> AppResult<Value>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<Value>>,
    {
        let key = Self::key(namespace, func, &kwargs);
        let Some(mut conn) = self.inner.redis().await else {
            return factory().await;
        };
        match conn.get::<_, Option<String>>(&key).await {
            Ok(Some(cached)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&cached) {
                    return Ok(v);
                }
                tracing::warn!("缓存值解析失败，按未命中处理 key={key}");
            }
            Ok(None) => {}
            Err(e) => {
                self.inner
                    .trip(&format!("get {}", truncate(&e.to_string(), 60)))
                    .await;
                return factory().await;
            }
        }
        let guard = self.lock_for(&key).await;
        let _held = guard.entry.lock.lock().await;
        let mut conn = match self.inner.redis().await {
            Some(c) => c,
            None => return factory().await,
        };
        match conn.get::<_, Option<String>>(&key).await {
            Ok(Some(cached)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&cached) {
                    return Ok(v);
                }
            }
            Ok(None) => {}
            Err(e) => {
                self.inner
                    .trip(&format!("get {}", truncate(&e.to_string(), 60)))
                    .await;
                return factory().await;
            }
        }
        let result = factory().await?;
        if let Ok(text) = serde_json::to_string(&result) {
            if let Err(e) = conn.set_ex::<_, _, ()>(&key, text, ttl_secs.max(1)).await {
                self.inner
                    .trip(&format!("set {}", truncate(&e.to_string(), 60)))
                    .await;
            }
        }
        Ok(result)
    }

    /// 进程内短 TTL bytes 缓存（single-flight，错误不缓存）。
    pub async fn local_bytes<F, Fut>(
        &self,
        key: &str,
        ttl_secs: u64,
        factory: F,
    ) -> AppResult<bytes::Bytes>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<bytes::Bytes>>,
    {
        if let Some(entry) = self.inner.local.get(key) {
            if Instant::now() < entry.0 {
                return Ok(entry.1.clone());
            }
        }
        self.inner.local.remove(key);
        let guard = self.lock_for(key).await;
        let _held = guard.entry.lock.lock().await;
        if let Some(entry) = self.inner.local.get(key) {
            if Instant::now() < entry.0 {
                return Ok(entry.1.clone());
            }
        }
        self.inner.local.remove(key);
        let bytes = factory().await?;
        let now = Instant::now();
        if self.inner.local.len() >= 512 {
            self.inner.local.retain(|_, (exp, _)| *exp > now);
            if self.inner.local.len() >= 512 {
                self.inner.local.clear();
            }
        }
        self.inner.local.insert(
            key.to_string(),
            (now + Duration::from_secs(ttl_secs.max(1)), bytes.clone()),
        );
        Ok(bytes)
    }

    /// 进程内短 TTL JSON 缓存（data Value）。
    pub async fn local_json<F, Fut>(&self, key: &str, ttl_secs: u64, factory: F) -> AppResult<Value>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<Value>>,
    {
        let bytes = self
            .local_bytes(key, ttl_secs, || async {
                let v = factory().await?;
                let raw = serde_json::to_vec(&v)
                    .map_err(|e| crate::error::AppError::Other(e.to_string()))?;
                Ok::<bytes::Bytes, crate::error::AppError>(bytes::Bytes::from(raw))
            })
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| crate::error::AppError::Other(e.to_string()))
    }

    pub fn local_remove_prefix(&self, prefix: &str) -> usize {
        let keys: Vec<String> = self
            .inner
            .local
            .iter()
            .filter(|e| e.key().starts_with(prefix))
            .map(|e| e.key().clone())
            .collect();
        let n = keys.len();
        for k in keys {
            self.inner.local.remove(&k);
        }
        n
    }

    /// 直接读 JSON（对应 Python `r.get(key)` + `json.loads`）
    pub async fn get_json(&self, key: &str) -> Option<Value> {
        let conn = self.inner.redis().await?;
        let mut conn = conn;
        match conn.get::<_, Option<String>>(key).await {
            Ok(Some(s)) => serde_json::from_str(&s).ok(),
            Ok(None) => None,
            Err(e) => {
                self.inner
                    .trip(&format!("get {}", truncate(&e.to_string(), 60)))
                    .await;
                None
            }
        }
    }

    /// 直接写 JSON（对应 Python `r.setex(key, ttl, json.dumps(value))`）
    pub async fn set_json(&self, key: &str, value: &Value, ttl_secs: u64) {
        let Some(mut conn) = self.inner.redis().await else {
            return;
        };
        if let Ok(text) = serde_json::to_string(value) {
            if let Err(e) = conn.set_ex::<_, _, ()>(key, text, ttl_secs.max(1)).await {
                self.inner
                    .trip(&format!("set {}", truncate(&e.to_string(), 60)))
                    .await;
            }
        }
    }

    /// 直接写字符串（对应 Python `r.setex(key, ttl, str)`）
    pub async fn set_string(&self, key: &str, value: &str, ttl_secs: u64) {
        let Some(mut conn) = self.inner.redis().await else {
            return;
        };
        if let Err(e) = conn.set_ex::<_, _, ()>(key, value, ttl_secs.max(1)).await {
            self.inner
                .trip(&format!("set {}", truncate(&e.to_string(), 60)))
                .await;
        }
    }

    pub async fn get_string(&self, key: &str) -> Option<String> {
        let mut conn = self.inner.redis().await?;
        match conn.get::<_, Option<String>>(key).await {
            Ok(v) => v,
            Err(e) => {
                self.inner
                    .trip(&format!("get {}", truncate(&e.to_string(), 60)))
                    .await;
                None
            }
        }
    }

    pub async fn remove(&self, key: &str) {
        let Some(mut conn) = self.inner.redis().await else {
            return;
        };
        if let Err(e) = conn.del::<_, ()>(key).await {
            self.inner
                .trip(&format!("del {}", truncate(&e.to_string(), 60)))
                .await;
        }
    }

    /// 按前缀失效（SCAN + 边界过滤，对应 Python `invalidate_prefix`）。
    /// 前缀后必须紧跟 `/` 或 `:`，避免 `api:review` 误删 `api:reviewx`。
    pub async fn invalidate_prefix(&self, prefix: &str) -> usize {
        let local_n = self.local_remove_prefix(prefix);
        let Some(mut conn) = self.inner.redis().await else {
            return local_n;
        };
        let mut n = local_n;
        let mut cursor: u64 = 0;
        let pattern = format!("{prefix}*");
        let head = prefix.len();
        loop {
            let res: Result<(u64, Vec<String>), redis::RedisError> = redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(&pattern)
                .arg("COUNT")
                .arg(500)
                .query_async(&mut conn)
                .await;
            let (next, keys) = match res {
                Ok(v) => v,
                Err(e) => {
                    self.inner
                        .trip(&format!("scan {}", truncate(&e.to_string(), 60)))
                        .await;
                    break;
                }
            };
            let batch: Vec<String> = keys
                .into_iter()
                .filter(|k| {
                    if k.len() > head {
                        let b = k.as_bytes()[head];
                        b == b'/' || b == b':'
                    } else {
                        false
                    }
                })
                .collect();
            if !batch.is_empty() {
                match conn.del::<_, i64>(batch).await {
                    Ok(c) => n += c as usize,
                    Err(e) => {
                        self.inner
                            .trip(&format!("del {}", truncate(&e.to_string(), 60)))
                            .await;
                        break;
                    }
                }
            }
            cursor = next;
            if cursor == 0 {
                break;
            }
        }
        if n > 0 {
            tracing::info!("Cache invalidated: {} ({} keys)", prefix, n);
        }
        n
    }

    /// 供测试/探活使用：Redis 当前是否可用
    pub async fn is_available(&self) -> bool {
        self.inner.redis().await.is_some()
    }
}

/// Python `json.dumps(obj, sort_keys=True, default=str)` 的等价实现：
/// 紧凑性与分隔符使用默认值（`, ` 与 `: `），非 ASCII 转义为 `\uXXXX`。
pub fn py_json(v: &Value) -> String {
    let mut out = String::new();
    write_py_json(v, &mut out);
    out
}

fn write_py_json(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => write_py_string(s, out),
        Value::Array(arr) => {
            out.push('[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_py_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_py_string(k, out);
                out.push_str(": ");
                write_py_json(&map[*k], out);
            }
            out.push('}');
        }
    }
}

fn write_py_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            // Python ensure_ascii=True：非 ASCII 一律转义
            c if (c as u32) > 0x7e => {
                let cp = c as u32;
                if cp <= 0xffff {
                    out.push_str(&format!("\\u{:04x}", cp));
                } else {
                    let v = cp - 0x10000;
                    let hi = 0xd800 + (v >> 10);
                    let lo = 0xdc00 + (v & 0x3ff);
                    out.push_str(&format!("\\u{:04x}\\u{:04x}", hi, lo));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// 兼容旧代码：JSON 往返克隆
#[allow(dead_code)]
pub fn clone_value(v: &Value) -> Value {
    v.clone()
}

#[allow(dead_code)]
fn _hash_marker(v: &Value) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// 测试辅助：等待并检查 Redis；不参与请求路径
#[allow(dead_code)]
pub async fn wait_redis() -> bool {
    let cache = AppCache::new();
    cache.is_available().await
}

#[allow(dead_code)]
fn _instant_marker() -> Instant {
    Instant::now()
}

pub type CacheResult<T> = AppResult<T>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn local_bytes_caches_single_flight_and_errors_not_cached() {
        let cache = AppCache::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let c = cache.clone();
            let calls = calls.clone();
            tasks.push(tokio::spawn(async move {
                c.local_bytes("t:key", 30, || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    Ok(bytes::Bytes::from_static(b"ok"))
                })
                .await
                .unwrap()
            }));
        }
        for t in tasks {
            assert_eq!(t.await.unwrap(), bytes::Bytes::from_static(b"ok"));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // 错误不写缓存
        let err = cache
            .local_bytes("t:err", 30, || async {
                Err::<bytes::Bytes, _>(crate::error::AppError::Other("boom".into()))
            })
            .await;
        assert!(err.is_err());
        let ok = cache
            .local_bytes("t:err", 30, || async {
                Ok(bytes::Bytes::from_static(b"after"))
            })
            .await
            .unwrap();
        assert_eq!(ok, bytes::Bytes::from_static(b"after"));
    }

    #[tokio::test]
    async fn local_json_and_prefix_removal() {
        let cache = AppCache::new();
        let v = cache
            .local_json("api:demo:1", 30, || async {
                Ok(serde_json::json!({"a": 1}))
            })
            .await
            .unwrap();
        assert_eq!(v["a"], 1);
        assert_eq!(cache.local_remove_prefix("api:demo"), 1);
        assert_eq!(cache.local_remove_prefix("api:demo"), 0);
    }

    #[tokio::test]
    async fn local_bytes_expires_after_ttl() {
        let cache = AppCache::new();
        let calls = Arc::new(AtomicUsize::new(0));
        for i in 0..2 {
            let c = calls.clone();
            let out = cache
                .local_bytes("ttl:key", 1, || async move {
                    let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                    Ok(bytes::Bytes::from(format!("v{n}")))
                })
                .await
                .unwrap();
            if i == 0 {
                assert_eq!(out, bytes::Bytes::from_static(b"v1"));
                tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
            } else {
                assert_eq!(out, bytes::Bytes::from_static(b"v2"));
            }
        }
    }
}
