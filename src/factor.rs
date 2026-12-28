//! 复权因子抓取与同步（对齐原 `app/data/fetcher.py` 的因子段）。
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use sqlx::AnyPool;

use crate::error::AppResult;
use crate::store;

const SINA_FACTOR_URL: &str = "https://finance.sina.com.cn/realstock/company/{sym}/{kind}.js";

pub fn sina_symbol(code: &str) -> String {
    let c = code.trim();
    if crate::codes::is_bj_code(c) {
        return String::new();
    }
    if c.starts_with('6') || c.starts_with('5') || c.starts_with('9') {
        format!("sh{c}")
    } else {
        format!("sz{c}")
    }
}

/// 解析新浪 `hfq.js` / `qfq.js`；结构异常返回 `None`，无有效事件返回 `Some(vec![])`。
pub fn parse_sina_factor_js(text: &str, kind: &str) -> Option<Vec<(String, f64)>> {
    if text.is_empty() || !text.contains('=') {
        return None;
    }
    let after = text.split_once('=')?.1;
    let start = after.find('{')?;
    let end = after.rfind('}')?;
    if end < start {
        return None;
    }
    let v: Value = serde_json::from_str(&after[start..=end]).ok()?;
    let arr = v.get("data")?.as_array()?;
    let mut parsed: Vec<(String, f64)> = Vec::new();
    for e in arr {
        let Some(obj) = e.as_object() else { continue };
        let d = match obj.get("d") {
            Some(Value::Null) | None => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        };
        let d: String = d.replace('-', "").trim().to_string();
        if d.len() != 8 || !d.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let f = match obj.get("f") {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        let Some(f) = f else { continue };
        if !f.is_finite() || f <= 0.0 {
            continue;
        }
        parsed.push((d, f));
    }
    if parsed.is_empty() {
        return Some(vec![]);
    }
    let mut out: Vec<(String, f64)> = Vec::new();
    if kind == "hfq" {
        for (d, f) in parsed {
            if d.as_str() > "19000101" && (f - 1.0).abs() > 1e-9 {
                out.push((d, f));
            }
        }
    } else {
        let base = parsed.iter().map(|(_, f)| *f).fold(0.0_f64, f64::max);
        for (d, f) in parsed {
            let hf = base / f;
            if d.as_str() > "19000101" && (hf - 1.0).abs() > 1e-9 {
                out.push((d, hf));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Some(out)
}

fn kline_close_map(klines: &[Value]) -> std::collections::HashMap<String, f64> {
    let mut raw_by_date = std::collections::HashMap::new();
    for item in klines {
        let Some(s) = item.as_str() else { continue };
        let parts: Vec<&str> = s.split(',').collect();
        if parts.is_empty() {
            continue;
        }
        let d = parts[0].replace('-', "");
        if d.len() != 8 || !d.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some(c) = parts.get(2).and_then(|x| x.parse::<f64>().ok()) else {
            continue;
        };
        if c > 0.0 {
            raw_by_date.insert(d, c);
        }
    }
    raw_by_date
}

pub fn parse_em_factor_klines(raw_klines: &[Value], hfq_klines: &[Value]) -> Vec<(String, f64)> {
    let raw_by_date = kline_close_map(raw_klines);
    let mut out: Vec<(String, f64)> = Vec::new();
    let mut last_f = 1.0_f64;
    for item in hfq_klines {
        let Some(s) = item.as_str() else { continue };
        let parts: Vec<&str> = s.split(',').collect();
        if parts.is_empty() {
            continue;
        }
        let d = parts[0].replace('-', "");
        if d.len() != 8 || !d.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some(ch) = parts.get(2).and_then(|x| x.parse::<f64>().ok()) else {
            continue;
        };
        let Some(&rc) = raw_by_date.get(&d) else {
            continue;
        };
        if rc <= 0.0 || ch <= 0.0 {
            continue;
        }
        let f = ch / rc;
        // 对齐 Python `_parse_em_factor_klines`：噪声阈值随股价变化，且只接受单调上升的新增因子
        let tol = 0.003_f64.max(0.02 / rc);
        if f > last_f && (f / last_f - 1.0) > tol {
            out.push((d, crate::modules::common::py_round(f, 6)));
            last_f = f;
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

async fn fetch_sina(http: &reqwest::Client, code: &str, kind: &str) -> Option<Vec<(String, f64)>> {
    let sym = sina_symbol(code);
    let template = std::env::var("SINA_FACTOR_URL")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| SINA_FACTOR_URL.to_string());
    let url = template.replace("{sym}", &sym).replace("{kind}", kind);
    let resp = http
        .get(url)
        .header("User-Agent", "Mozilla/5.0")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let text = resp.text().await.ok()?;
    parse_sina_factor_js(&text, kind)
}

fn is_six_digit(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

async fn fetch_em(http: &reqwest::Client, code: &str) -> Option<Vec<(String, f64)>> {
    if !is_six_digit(code) || crate::codes::is_bj_code(code) {
        return None;
    }
    let secid = if code.starts_with('5') || code.starts_with('6') || code.starts_with('9') {
        format!("1.{code}")
    } else {
        format!("0.{code}")
    };
    let fetch = |fqt: &'static str| {
        let http = http.clone();
        let secid = secid.clone();
        async move {
            let em_url = std::env::var("EASTMONEY_FACTOR_URL")
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    "https://push2his.eastmoney.com/api/qt/stock/kline/get".to_string()
                });
            let resp = http
                .get(em_url)
                .header("User-Agent", "Mozilla/5.0")
                .query(&[
                    ("secid", secid.as_str()),
                    ("klt", "101"),
                    ("fqt", fqt),
                    ("beg", "19900101"),
                    ("end", "20500101"),
                    ("lmt", "10000"),
                    ("fields1", "f1,f2,f3,f4,f5,f6"),
                    ("fields2", "f51,f52,f53,f54,f55,f56,f57,f58"),
                ])
                .timeout(std::time::Duration::from_secs(15))
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let v: Value = resp.json().await.ok()?;
            v.get("data")?.get("klines")?.as_array().cloned()
        }
    };
    let raw_k = tokio::join!(fetch("0"));
    let hfq_k = fetch("2").await;
    let raw_k = raw_k.0?;
    let hfq_k = hfq_k?;
    let events = parse_em_factor_klines(&raw_k, &hfq_k);
    if events.is_empty() && raw_k.len() < 2 {
        return None;
    }
    Some(events)
}

pub async fn fetch_adj_factors(
    http: &reqwest::Client,
    code: &str,
) -> Option<(Vec<(String, f64)>, String)> {
    let c = code.trim();
    if !is_six_digit(c) || crate::codes::is_bj_code(c) {
        return None;
    }
    let mut empty_sina: Option<(Vec<(String, f64)>, String)> = None;
    for kind in ["hfq", "qfq"] {
        if let Some(ev) = fetch_sina(http, c, kind).await {
            if !ev.is_empty() {
                return Some((ev, format!("sina-{kind}")));
            }
            if empty_sina.is_none() {
                empty_sina = Some((ev, format!("sina-{kind}")));
            }
        }
    }
    if let Some(empty) = empty_sina {
        // 新浪两个文件都为空壳时，用东财交叉确认；东财有事件则以东财为准，否则保留合法空事件
        if let Some(ev) = fetch_em(http, c).await {
            if !ev.is_empty() {
                return Some((ev, "em".to_string()));
            }
        }
        return Some(empty);
    }
    fetch_em(http, c).await.map(|ev| (ev, "em".to_string()))
}

pub fn now_hhmm() -> (u32, u32) {
    let now = crate::time::now_cn();
    use chrono::Timelike;
    (now.hour(), now.minute())
}

const FACTOR_FAIL_COOLDOWN: Duration = Duration::from_secs(600);
static FACTOR_FAIL_UNTIL: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
static FACTOR_LOCKS: OnceLock<tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

fn fail_until() -> &'static Mutex<HashMap<String, Instant>> {
    FACTOR_FAIL_UNTIL.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn factor_lock(code: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut m = FACTOR_LOCKS
        .get_or_init(|| tokio::sync::Mutex::new(HashMap::new()))
        .lock()
        .await;
    m.entry(code.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn is_fresh_stamp(
    stamp: &str,
    now: &chrono::DateTime<chrono::FixedOffset>,
    is_td: Option<bool>,
) -> bool {
    if stamp.is_empty() {
        return false;
    }
    if is_td == Some(false) {
        let Ok(sd) = chrono::NaiveDate::parse_from_str(
            &stamp.chars().take(10).collect::<String>(),
            "%Y-%m-%d",
        ) else {
            return true;
        };
        return (now.date_naive() - sd).num_days() <= 10;
    }
    let today = now.format("%Y-%m-%d").to_string();
    if !stamp.starts_with(&today) {
        return false;
    }
    let hm: String = stamp.chars().skip(11).take(5).collect();
    if now.format("%H%M").to_string().as_str() < "0915" {
        return true;
    }
    hm.as_str() >= "09:15"
}

async fn trading_day_safe(pool: &AnyPool, today: &str) -> Option<bool> {
    store::is_trading_day(pool, today).await.ok().flatten()
}

pub async fn factor_fresh_today(pool: &AnyPool, code: &str) -> bool {
    if crate::codes::is_bj_code(code) {
        return false;
    }
    let stamp = match store::adj_factor_synced_stamp(pool, code).await {
        Ok(s) => s,
        Err(_) => return false,
    };
    let now = crate::time::now_cn();
    let today = now.format("%Y%m%d").to_string();
    let is_td = trading_day_safe(pool, &today).await;
    is_fresh_stamp(&stamp, &now, is_td)
}

pub async fn sync_adj_factor(
    http: &reqwest::Client,
    pool: &AnyPool,
    code: &str,
    force: bool,
) -> AppResult<bool> {
    let c = code.trim();
    if c.is_empty() || crate::codes::is_bj_code(c) {
        return Ok(false);
    }
    let lock = factor_lock(c).await;
    let _guard = lock.lock().await;
    if !force && factor_fresh_today(pool, c).await {
        return Ok(true);
    }
    if !force {
        let fu = fail_until().lock().unwrap_or_else(|e| e.into_inner());
        if fu.get(c).map(|t| *t > Instant::now()).unwrap_or(false) {
            return Ok(false);
        }
    }
    let Some((events, source)) = fetch_adj_factors(http, c).await else {
        fail_until()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(c.to_string(), Instant::now() + FACTOR_FAIL_COOLDOWN);
        tracing::warn!(
            "复权因子抓取失败 {c}：保留现有因子，待 {} 秒后重试",
            FACTOR_FAIL_COOLDOWN.as_secs()
        );
        return Ok(false);
    };
    match store::replace_adj_factors(pool, c, &events, &source).await {
        Ok(_) => {
            fail_until()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(c);
            Ok(true)
        }
        Err(e) => {
            fail_until()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(c.to_string(), Instant::now() + FACTOR_FAIL_COOLDOWN);
            tracing::warn!("复权因子落库失败 {c}: {}", e.message());
            Ok(false)
        }
    }
}

/// 批量确保一组标的因子新鲜（对齐 Python `sync_adj_factors`）：
/// 一次分组查询取回全部时间戳，只对 stale 的票并发（最多 4 个）刷新，读路径不因单票失败中断。
pub async fn sync_adj_factors(
    http: &reqwest::Client,
    pool: &AnyPool,
    codes: &[String],
    max_workers: usize,
) {
    let mut cs: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in codes {
        let c = raw.trim();
        if c.is_empty()
            || !is_six_digit(c)
            || crate::codes::is_bj_code(c)
            || !seen.insert(c.to_string())
        {
            continue;
        }
        cs.push(c.to_string());
    }
    if cs.is_empty() {
        return;
    }
    let now = crate::time::now_cn();
    let today = now.format("%Y%m%d").to_string();
    let is_td = trading_day_safe(pool, &today).await;
    let mut stamps: HashMap<String, String> = HashMap::new();
    for batch in cs.chunks(400) {
        let ph = vec!["?"; batch.len()].join(",");
        let binds: Vec<crate::db::DbVal> = batch.iter().map(crate::db::DbVal::text).collect();
        if let Ok(rows) = crate::db::fetch_all(
            pool,
            &format!(
                "SELECT code, MAX(updated_at) AS stamp FROM adj_factor WHERE code IN ({ph}) GROUP BY code"
            ),
            &binds,
        )
        .await
        {
            for r in rows {
                if let (Some(c), Some(s)) = (
                    r.get("code").and_then(Value::as_str),
                    r.get("stamp").and_then(Value::as_str),
                ) {
                    stamps.insert(c.to_string(), s.to_string());
                }
            }
        }
    }
    let stale: Vec<String> = cs
        .into_iter()
        .filter(|c| !is_fresh_stamp(stamps.get(c).map(String::as_str).unwrap_or(""), &now, is_td))
        .collect();
    if stale.is_empty() {
        return;
    }
    let workers = max_workers.max(1).min(stale.len());
    let sem = Arc::new(tokio::sync::Semaphore::new(workers));
    let mut handles = Vec::new();
    for c in stale {
        let sem = sem.clone();
        let http = http.clone();
        let pool = pool.clone();
        handles.push(tokio::spawn(async move {
            let Ok(_p) = sem.acquire().await else { return };
            let _ = sync_adj_factor(&http, &pool, &c, false).await;
        }));
    }
    for h in handles {
        let _ = h.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hfq_and_qfq() {
        let text = r#"var x={"data":[{"d":"2025-01-03","f":"2.0"},{"d":"2024-06-01","f":"1.5"}]};"#;
        let hfq = parse_sina_factor_js(text, "hfq").unwrap();
        assert_eq!(
            hfq,
            vec![("20240601".into(), 1.5), ("20250103".into(), 2.0)]
        );
        let qfq = parse_sina_factor_js(text, "qfq").unwrap();
        assert_eq!(qfq, vec![("20240601".into(), 1.3333333333333333)]);
        assert!(parse_sina_factor_js("bad", "hfq").is_none());
    }

    #[test]
    fn parse_em_ratio() {
        let raw = vec![
            Value::from("2025-01-02,10,10,10,10,1"),
            Value::from("2025-01-03,5,5,5,5,1"),
        ];
        let hfq = vec![
            Value::from("2025-01-02,10,10,10,10,1"),
            Value::from("2025-01-03,10,10,10,10,1"),
        ];
        let ev = parse_em_factor_klines(&raw, &hfq);
        assert_eq!(ev, vec![("20250103".into(), 2.0)]);
    }
}
