//! 登录失败限流（对齐 `app/login_guard.py`，进程内单实例语义）。
//!
//! - 固定窗口（默认 15 分钟）内累计失败次数；
//! - 两个维度：同一 `(IP, 账号)` 默认 5 次，同一 IP 默认 20 次；
//! - 登录成功只清零该 `(IP, 账号)`，IP 桶保留到窗口结束；
//! - 只记录失败次数、不保存密码；使用单调时钟。
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PRUNE_THRESHOLD: usize = 1024;

#[derive(Clone)]
struct Bucket {
    count: i64,
    since: Instant,
}

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

struct Inner {
    max_fails: i64,
    ip_max_fails: i64,
    window: Duration,
    clock: Clock,
    by_account: HashMap<(String, String), Bucket>,
    by_ip: HashMap<String, Bucket>,
}

#[derive(Clone)]
pub struct LoginGuard {
    inner: Arc<Mutex<Inner>>,
}

fn norm(account: &str) -> String {
    account.trim().to_lowercase()
}

impl LoginGuard {
    pub fn new(max_fails: i64, ip_max_fails: i64, window_sec: i64) -> Self {
        Self::with_clock(max_fails, ip_max_fails, window_sec, Arc::new(Instant::now))
    }

    pub fn with_clock(max_fails: i64, ip_max_fails: i64, window_sec: i64, clock: Clock) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                max_fails: max_fails.max(1),
                ip_max_fails: ip_max_fails.max(1),
                window: Duration::from_secs(window_sec.max(1) as u64),
                clock,
                by_account: HashMap::new(),
                by_ip: HashMap::new(),
            })),
        }
    }

    /// 返回还需等待的秒数；0 表示放行。
    pub fn retry_after(&self, ip: &str, account: &str) -> i64 {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = (inner.clock)();
        let key = (ip.to_string(), norm(account));
        let mut wait = 0i64;
        for (bucket, limit) in [
            (inner.by_account.get(&key), inner.max_fails),
            (inner.by_ip.get(ip), inner.ip_max_fails),
        ] {
            if let Some(b) = bucket {
                if b.count < limit {
                    continue;
                }
                let deadline = b.since + inner.window;
                if deadline > now {
                    let left = deadline - now;
                    // Python: int(left) + 1（left 为正，int 即向下取整秒）
                    wait = wait.max(left.as_secs() as i64 + 1);
                }
            }
        }
        wait
    }

    /// 记录一次失败。
    pub fn fail(&self, ip: &str, account: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = (inner.clock)();
        let window = inner.window;
        let key = (ip.to_string(), norm(account));
        let b = bump(inner.by_account.get(&key), now, window);
        inner.by_account.insert(key, b);
        let b = bump(inner.by_ip.get(ip), now, window);
        inner.by_ip.insert(ip.to_string(), b);
        if inner.by_account.len() + inner.by_ip.len() > PRUNE_THRESHOLD {
            let window = inner.window;
            inner
                .by_account
                .retain(|_, b| now.duration_since(b.since) < window);
            inner
                .by_ip
                .retain(|_, b| now.duration_since(b.since) < window);
        }
    }

    /// 登录成功：清掉该 (IP, 账号) 的失败计数（IP 桶保留到窗口结束）。
    pub fn success(&self, ip: &str, account: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.by_account.remove(&(ip.to_string(), norm(account)));
    }

    pub fn reset(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.by_account.clear();
        inner.by_ip.clear();
    }
}

fn bump(bucket: Option<&Bucket>, now: Instant, window: Duration) -> Bucket {
    match bucket {
        Some(b) if now.duration_since(b.since) < window => Bucket {
            count: b.count + 1,
            since: b.since,
        },
        _ => Bucket {
            count: 1,
            since: now,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestClock {
        base: Instant,
        secs: Arc<AtomicU64>,
    }
    impl TestClock {
        fn new() -> Self {
            Self {
                base: Instant::now(),
                secs: Arc::new(AtomicU64::new(0)),
            }
        }
        fn clock(&self) -> Clock {
            let base = self.base;
            let secs = self.secs.clone();
            Arc::new(move || base + Duration::from_secs(secs.load(Ordering::SeqCst)))
        }
        fn advance(&self, s: u64) {
            self.secs.fetch_add(s, Ordering::SeqCst);
        }
    }

    #[test]
    fn blocks_after_account_limit() {
        let c = TestClock::new();
        let g = LoginGuard::with_clock(3, 10, 60, c.clock());
        for _ in 0..3 {
            assert_eq!(g.retry_after("1.1.1.1", "Alice"), 0);
            g.fail("1.1.1.1", "Alice");
        }
        assert!(g.retry_after("1.1.1.1", "alice") > 0);
        assert_eq!(g.retry_after("1.1.1.1", "bob"), 0);
        assert_eq!(g.retry_after("2.2.2.2", "alice"), 0);
        c.advance(61);
        assert_eq!(g.retry_after("1.1.1.1", "alice"), 0);
    }

    #[test]
    fn ip_limit_across_accounts() {
        let c = TestClock::new();
        let g = LoginGuard::with_clock(3, 4, 60, c.clock());
        for i in 0..4 {
            g.fail("1.1.1.1", &format!("user{i}"));
        }
        assert!(g.retry_after("1.1.1.1", "newuser") > 0);
        assert_eq!(g.retry_after("2.2.2.2", "newuser"), 0);
    }

    #[test]
    fn success_clears_account_only() {
        let c = TestClock::new();
        let g = LoginGuard::with_clock(2, 2, 60, c.clock());
        g.fail("1.1.1.1", "alice");
        g.fail("1.1.1.1", "alice");
        assert!(g.retry_after("1.1.1.1", "alice") > 0);
        g.success("1.1.1.1", "alice");
        assert!(g.retry_after("1.1.1.1", "alice") > 0);
        c.advance(61);
        assert_eq!(g.retry_after("1.1.1.1", "alice"), 0);
    }

    #[test]
    fn reset_clears_all() {
        let c = TestClock::new();
        let g = LoginGuard::with_clock(1, 1, 60, c.clock());
        g.fail("1.1.1.1", "alice");
        g.reset();
        assert_eq!(g.retry_after("1.1.1.1", "alice"), 0);
    }
}
