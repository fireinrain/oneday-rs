//! SOCKS5 代理池（对齐原 `app/proxy_pool.py`）：大盘资金流接口的降级出口。
//!
//! 数据源：github 上 HankNovic/ProxyClean 的 SOCKS5.txt，只保留 `#cn` 节点。
//! 请求策略：直连优先 → sticky 节点 → 列表轮转（失败节点 120s 冷却，300s 内粘滞复用），
//! Python 端用 PySocks 走 socks5h，Rust 端用 reqwest 的 socks feature（`socks5h://`）。
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{json, Value};

use crate::cache::AppCache;

const SOURCE_URL: &str =
    "https://raw.githubusercontent.com/HankNovic/ProxyClean/refs/heads/main/SOCKS5.txt";
const REDIS_KEY: &str = "proxy_pool:socks5_cn";

const MAX_ATTEMPTS: usize = 6;
const DIRECT_TIMEOUT_SECS: u64 = 4;
const PROXY_TIMEOUT_SECS: u64 = 5;
const COOLDOWN_SECS: f64 = 120.0;
const STICKY_TTL_SECS: f64 = 3600.0;
pub const REFRESH_INTERVAL_SECS: f64 = 6.0 * 3600.0;

#[derive(Default)]
struct PoolState {
    proxies: Vec<String>,
    sticky: Option<String>,
    sticky_ts: f64,
    cooldown: std::collections::HashMap<String, f64>,
    last_refresh: f64,
}

static POOL: LazyLock<Mutex<PoolState>> = LazyLock::new(|| Mutex::new(PoolState::default()));
static LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"socks5://([0-9.]+:\d+)\s*#?\s*(cn|CN)?").expect("valid regex"));

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 当前内存中的 cn 节点列表。
pub fn list_cn_proxies() -> Vec<String> {
    let guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    guard.proxies.clone()
}

/// 上次成功刷新时间戳（秒，0 表示从未刷新）。
pub fn last_refresh_ts() -> f64 {
    let guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    guard.last_refresh
}

/// 解析 SOCKS5.txt 文本，只保留 cn 节点并去重（对齐 `_parse`）。
pub fn parse_nodes(text: &str) -> Vec<String> {
    let mut nodes: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some(m) = LINE_RE.captures(line) else {
            continue;
        };
        let cc = m.get(2).map(|x| x.as_str()).unwrap_or("");
        if !cc.eq_ignore_ascii_case("cn") {
            continue;
        }
        let addr = m.get(1).map(|x| x.as_str()).unwrap_or("").to_string();
        if !nodes.contains(&addr) {
            nodes.push(addr);
        }
    }
    nodes
}

async fn save_redis(cache: &AppCache, nodes: &[String]) {
    let val = serde_json::to_string(nodes).unwrap_or_else(|_| "[]".to_string());
    cache
        .set_string(REDIS_KEY, &val, (REFRESH_INTERVAL_SECS as u64) * 4)
        .await;
}

async fn load_redis(cache: &AppCache) -> Vec<String> {
    let Some(raw) = cache.get_string(REDIS_KEY).await else {
        return Vec::new();
    };
    serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// 拉取并更新 cn 节点清单；网络不可用时可回退 Redis/旧内存（对齐 `refresh_proxies`）。
pub async fn refresh_proxies(http: &reqwest::Client, cache: &AppCache, reuse_ok: bool) -> usize {
    let fetch = async {
        let r = http
            .get(SOURCE_URL)
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .map_err(|e| crate::error::format_reqwest_error(&e))?;
        if !r.status().is_success() {
            return Err(crate::error::requests_http_error(
                r.status(),
                r.url().as_str(),
            ));
        }
        let text = r
            .text()
            .await
            .map_err(|e| crate::error::format_reqwest_error(&e))?;
        let nodes = parse_nodes(&text);
        if nodes.is_empty() {
            return Err("源返回空列表".to_string());
        }
        Ok::<Vec<String>, String>(nodes)
    }
    .await;
    let nodes = match fetch {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!(
                "proxy_pool: 拉取失败：{}",
                e.chars().take(120).collect::<String>()
            );
            if reuse_ok {
                let cached = load_redis(cache).await;
                if !cached.is_empty() {
                    {
                        let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
                        guard.proxies = cached.clone();
                    }
                    tracing::info!("proxy_pool: 已从 redis 复用 {} 个节点", cached.len());
                    return cached.len();
                }
            }
            return list_cn_proxies().len();
        }
    };
    {
        let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
        guard.proxies = nodes.clone();
        guard.last_refresh = now_ts();
        guard.cooldown.clear();
    }
    save_redis(cache, &nodes).await;
    tracing::info!(
        "proxy_pool: cn 节点 {} 个: {}",
        nodes.len(),
        nodes.join(", ")
    );
    nodes.len()
}

/// 进程启动/定时触发：Redis 有数据直接用，否则在线刷新（对齐 `try_load`）。
pub async fn try_load(http: &reqwest::Client, cache: &AppCache) -> usize {
    if last_refresh_ts() > 0.0 && now_ts() - last_refresh_ts() < REFRESH_INTERVAL_SECS {
        return list_cn_proxies().len();
    }
    let cached = load_redis(cache).await;
    if !cached.is_empty() {
        let n = cached.len();
        {
            let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
            guard.proxies = cached;
            guard.last_refresh = now_ts();
        }
        tracing::info!("proxy_pool: 复用 Redis 节点 {n} 个");
        return n;
    }
    refresh_proxies(http, cache, true).await
}

/// 赫选序列：None 表示直连；sticky 次之；最后为列表轮转（跳过冷却），最多 MAX_ATTEMPTS 个。
fn candidates() -> Vec<Option<String>> {
    let (proxies, sticky, sticky_ts, cooldown) = {
        let guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.proxies.clone(),
            guard.sticky.clone(),
            guard.sticky_ts,
            guard.cooldown.clone(),
        )
    };
    let now = now_ts();
    let mut order: Vec<Option<String>> = vec![None];
    if let Some(st) = &sticky {
        if now - sticky_ts < STICKY_TTL_SECS {
            order.push(Some(st.clone()));
        }
    }
    for p in &proxies {
        if Some(p) == sticky.as_ref() {
            continue;
        }
        if cooldown.get(p).copied().unwrap_or(0.0) > now {
            continue;
        }
        order.push(Some(p.clone()));
    }
    if order.len() == 1 && !proxies.is_empty() {
        tracing::info!("proxy_pool: 全部节点冷却中，重置一次");
        {
            let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
            guard.cooldown.clear();
        }
        return candidates();
    }
    order.truncate(MAX_ATTEMPTS);
    order
}

fn mark_ok(node: Option<&str>) {
    let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    guard.sticky = node.map(str::to_string);
    guard.sticky_ts = now_ts();
}

fn mark_fail(node: Option<&str>) {
    let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let key = node.unwrap_or("direct").to_string();
    guard.cooldown.insert(key, now_ts() + COOLDOWN_SECS);
    if let Some(n) = node {
        if guard.sticky.as_deref() == Some(n) {
            guard.sticky = None;
        }
    }
}

async fn fetch_json(
    client: &reqwest::Client,
    url: &str,
    params: &[(String, String)],
    headers: &[(&str, &str)],
    timeout_secs: u64,
) -> Result<Value, String> {
    let mut req = client
        .get(url)
        .query(params)
        .timeout(Duration::from_secs(timeout_secs));
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| crate::error::format_reqwest_error(&e))?;
    let resp = resp
        .error_for_status()
        .map_err(|e| crate::error::format_reqwest_error(&e))?;
    resp.json::<Value>()
        .await
        .map_err(|e| crate::error::format_reqwest_error(&e))
}

fn proxy_client(node: &str) -> Result<reqwest::Client, String> {
    let proxy = reqwest::Proxy::all(format!("socks5h://{node}")).map_err(|e| e.to_string())?;
    reqwest::Client::builder()
        .no_proxy()
        .proxy(proxy)
        .build()
        .map_err(|e| e.to_string())
}

/// 直连按 urls 顺序尝试，失败走 cn 代理，返回东财接口的 data 字典（对齐 `fetch_capital_flow`）。
pub async fn fetch_capital_flow(
    state: &crate::state::AppState,
    urls: &[&str],
    params: &[(String, String)],
    headers: &[(&str, &str)],
) -> Result<Value, String> {
    let mut last = String::new();
    let has_pool = !list_cn_proxies().is_empty();
    if !has_pool {
        try_load(&state.http, &state.cache).await;
    }
    for node in candidates() {
        let tested_urls: Vec<&str> = if node.is_none() {
            urls.to_vec()
        } else {
            urls.iter().take(1).copied().collect()
        };
        let tag = match &node {
            None => "直连".to_string(),
            Some(n) => format!("s5 {n}"),
        };
        let client_res = match &node {
            None => Ok(state.http.clone()),
            Some(n) => proxy_client(n),
        };
        for url in tested_urls {
            let res = match &client_res {
                Ok(client) => {
                    let timeout_secs = if node.is_none() {
                        DIRECT_TIMEOUT_SECS
                    } else {
                        PROXY_TIMEOUT_SECS
                    };
                    fetch_json(client, url, params, headers, timeout_secs).await
                }
                Err(e) => Err(e.clone()),
            };
            match res {
                Ok(v) => {
                    let data = v.get("data").cloned().unwrap_or(Value::Null);
                    let empty =
                        data.is_null() || data.as_object().map(|o| o.is_empty()).unwrap_or(false);
                    if !empty {
                        mark_ok(node.as_deref());
                        tracing::info!("proxy_pool: {tag} 成功");
                        return Ok(data);
                    }
                    let msg = if node.is_none() {
                        "直连返回空 data".to_string()
                    } else {
                        "代理返回空 data".to_string()
                    };
                    last = msg;
                    mark_fail(node.as_deref());
                    tracing::info!("proxy_pool: {tag} 失败：{last}");
                }
                Err(e) => {
                    last = e;
                    mark_fail(node.as_deref());
                    tracing::info!(
                        "proxy_pool: {tag} 失败：{}",
                        last.chars().take(100).collect::<String>()
                    );
                }
            }
        }
    }
    Err(last)
}

/// 当前池状态（调试/测试用）。
pub fn state_snapshot() -> Value {
    let guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    json!({
        "proxies": guard.proxies,
        "sticky": guard.sticky,
        "sticky_ts": guard.sticky_ts,
        "cooldown": guard.cooldown,
        "last_refresh": guard.last_refresh,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keeps_only_cn_nodes_and_dedups() {
        let text = "socks5://1.2.3.4:1080 #cn\nsocks5://5.6.7.8:1080 #us\n\
                    socks5://1.2.3.4:1080 #cn\nsocks5://9.9.9.9:1080 #CN\n";
        assert_eq!(parse_nodes(text), vec!["1.2.3.4:1080", "9.9.9.9:1080"]);
    }

    #[test]
    fn candidates_direct_first_then_sticky_then_pool() {
        {
            let mut g = POOL.lock().unwrap_or_else(|e| e.into_inner());
            g.proxies = vec!["1.1.1.1:1080".into(), "2.2.2.2:1080".into()];
            g.sticky = Some("2.2.2.2:1080".into());
            g.sticky_ts = now_ts();
            g.cooldown.clear();
        }
        let c = candidates();
        assert_eq!(c[0], None);
        assert_eq!(c[1], Some("2.2.2.2:1080".to_string()));
        assert_eq!(c[2], Some("1.1.1.1:1080".to_string()));
        assert_eq!(c.len(), 3);
        {
            let mut g = POOL.lock().unwrap_or_else(|e| e.into_inner());
            g.proxies.clear();
            g.sticky = None;
            g.cooldown.clear();
        }
    }
}
