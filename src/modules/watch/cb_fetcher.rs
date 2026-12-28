//! 可转债「显著放量」观察池抓取（对齐 `app/data/cb_fetcher.py`）。
//!
//! 口径：当日成交额 ≥ 前 10 个交易日成交额中位数 × 3，且当日成交额 ≥ 1 亿元。
//! 转债↔正股映射主源为东财 clist；原实现的 akshare/同花顺兜底在 Rust 侧不可用
//! （见模块文档与 NEEDS_CONFIRMATION Q-002）。
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde_json::{json, Map, Value};

use crate::db::{self, RowMap};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

use super::cb_volume;
use super::quotes::fetch_quotes_full;

const CLIST_URL: &str = "https://16.push2.eastmoney.com/api/qt/clist/get";
/// 东财 datacenter-web 可转债列表（akshare `bond_cb_list_em` / 旧名 `bond_zh_cov` 的直连源）
const DATACENTER_URL: &str = "https://datacenter-web.eastmoney.com/api/data/v1/get";
const CB_LIST_QUOTE_COLUMNS: &str = "f2~01~CONVERT_STOCK_CODE~CONVERT_STOCK_PRICE,f235~10~SECURITY_CODE~TRANSFER_PRICE,f236~10~SECURITY_CODE~TRANSFER_VALUE,f2~10~SECURITY_CODE~CURRENT_BOND_PRICE,f237~10~SECURITY_CODE~TRANSFER_PREMIUM_RATIO,f239~10~SECURITY_CODE~RESALE_TRIG_PRICE,f240~10~SECURITY_CODE~REDEEM_TRIG_PRICE,f23~01~CONVERT_STOCK_CODE~PBV_RATIO";
const TX_KLINE_URL: &str = "https://proxy.finance.qq.com/ifzqgtimg/appstock/app/newfqkline/get";
const KLINE_URL: &str = "https://push2his.eastmoney.com/api/qt/stock/kline/get";
const CLIST_FIELDS: &str = "f12,f13,f14,f26,f232,f233,f234";

const BASE_DAYS: usize = 10; // 放量倍数基线
const RATIO_MIN: f64 = 3.0;
const AMOUNT_MIN: f64 = 1e8; // 1 亿元
const FETCH_DAYS: i64 = 130; // 一次抓取的日历天窗口
const KEEP_DAYS: i64 = 90;
const MAX_WORKERS: usize = 12;
const EM_COOLDOWN: Duration = Duration::from_secs(300);

static EM_DOWN_UNTIL: OnceLock<Mutex<Instant>> = OnceLock::new();

/// 东财 clist 返回的转债条目。
#[derive(Debug, Clone)]
pub struct Cb {
    pub code: String,
    pub name: String,
    pub market: i64,
    pub stock_code: String,
    pub stock_name: String,
    pub stock_market: i64,
    pub list_date: String,
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse::<f64>().ok(),
        _ => None,
    }
}

fn str_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

async fn get_json(state: &AppState, url: &str, params: &[(&str, String)]) -> Result<Value, String> {
    let tries = state.config.fetch_retry.max(1) as usize;
    let mut last = String::new();
    for i in 0..tries {
        let res = async {
            let r = state
                .http
                .get(url)
                .query(params)
                .header("Referer", "https://quote.eastmoney.com/")
                .send()
                .await
                .map_err(|e| crate::error::format_reqwest_error(&e))?;
            let r = r
                .error_for_status()
                .map_err(|e| crate::error::format_reqwest_error(&e))?;
            r.json::<Value>()
                .await
                .map_err(|e| crate::error::format_reqwest_error(&e))
        }
        .await;
        match res {
            Ok(v) => return Ok(v),
            Err(e) => {
                last = e;
                if i + 1 < tries {
                    tokio::time::sleep(Duration::from_millis(600 * (i as u64 + 1))).await;
                }
            }
        }
    }
    Err(format!("可转债数据源抓取失败 {url}: {last}"))
}

async fn universe_from_clist(state: &AppState) -> Result<Vec<Cb>, String> {
    let mut out: Vec<Cb> = Vec::new();
    for page in 1..8 {
        let params = [
            ("pn", page.to_string()),
            ("pz", "100".to_string()),
            ("po", "1".to_string()),
            ("np", "1".to_string()),
            ("ut", "bd1d9ddb04089700cf9c27f6f7426281".to_string()),
            ("fltt", "2".to_string()),
            ("invt", "2".to_string()),
            ("fid", "f243".to_string()),
            ("fs", "b:MK0354".to_string()),
            ("fields", CLIST_FIELDS.to_string()),
        ];
        let v = get_json(state, CLIST_URL, &params).await?;
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        let diff = data
            .get("diff")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if diff.is_empty() {
            break;
        }
        for x in &diff {
            let code = str_of(x.get("f12"));
            let stock = str_of(x.get("f232"));
            if code.is_empty()
                || stock.is_empty()
                || crate::codes::is_bj_code(&code)
                || crate::codes::is_bj_code(&stock)
            {
                continue;
            }
            out.push(Cb {
                code,
                name: str_of(x.get("f14")),
                market: num(x.get("f13")).map(|v| v as i64).unwrap_or(1),
                stock_code: stock,
                stock_name: str_of(x.get("f234")),
                stock_market: num(x.get("f233")).map(|v| v as i64).unwrap_or(1),
                list_date: str_of(x.get("f26")),
            });
        }
        if out.len() >= data.get("total").and_then(Value::as_i64).unwrap_or(0) as usize {
            break;
        }
    }
    Ok(out)
}

fn f64_of(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() || t == "-" {
                None
            } else {
                t.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

/// 对齐源 `_universe_from_akshare`（akshare `bond_cb_list_em` / 旧名 `bond_zh_cov`）：
/// 东财 datacenter-web `RPT_BOND_CB_LIST`，pageSize=500 按 `PUBLIC_START_DATE` 倒序分页。
/// 注意 clist（push2 域名）在海内外部分网络会被拒，而 datacenter-web 域名独立可用。
async fn universe_from_datacenter(state: &AppState) -> Result<Vec<Cb>, String> {
    let mut out: Vec<Cb> = Vec::new();
    let mut page = 1i64;
    let mut total_pages = 1i64;
    while page <= total_pages {
        let params = [
            ("sortColumns", "PUBLIC_START_DATE".to_string()),
            ("sortTypes", "-1".to_string()),
            ("pageSize", "500".to_string()),
            ("pageNumber", page.to_string()),
            ("reportName", "RPT_BOND_CB_LIST".to_string()),
            ("columns", "ALL".to_string()),
            ("quoteColumns", CB_LIST_QUOTE_COLUMNS.to_string()),
            ("source", "WEB".to_string()),
            ("client", "WEB".to_string()),
        ];
        let v = get_json(state, DATACENTER_URL, &params).await?;
        let result = v.get("result").cloned().unwrap_or(Value::Null);
        if page == 1 {
            total_pages = result.get("pages").and_then(Value::as_i64).unwrap_or(1);
        }
        let data = result
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for x in &data {
            let code = str_of(x.get("SECURITY_CODE")).trim().to_string();
            let stock = str_of(x.get("CONVERT_STOCK_CODE")).trim().to_string();
            let listed_raw = str_of(x.get("LISTING_DATE")).trim().to_lowercase();
            // akshare 把 LISTING_DATE（YYYY-MM-DD HH:MM:SS）转成 date 后再 str()
            let listed = if listed_raw.len() >= 10 && listed_raw.as_bytes().get(4) == Some(&b'-') {
                listed_raw[..10].to_string()
            } else {
                listed_raw
            };
            let price = f64_of(x.get("CURRENT_BOND_PRICE"));
            // 源过滤：只留沪深可转债（11/12 开头）、有正股代码、已上市、有正报价
            if !(code.starts_with("11") || code.starts_with("12")) || stock.is_empty() {
                continue;
            }
            if crate::codes::is_bj_code(&code) || crate::codes::is_bj_code(&stock) {
                continue;
            }
            if matches!(listed.as_str(), "" | "nat" | "nan" | "none") {
                continue;
            }
            // 源 akshare 把 "-" 变成 NaN，`price is None or price <= 0` 对 NaN 为 False，
            // 因此缺失报价（"-"/null）不会过滤掉；只有解析为数值且 <= 0 时才跳过。
            if price.map(|p| p <= 0.0).unwrap_or(false) {
                continue;
            }
            out.push(Cb {
                code: code.clone(),
                name: str_of(x.get("SECURITY_NAME_ABBR")).trim().to_string(),
                market: if code.starts_with("11") { 1 } else { 0 },
                stock_code: stock.clone(),
                stock_name: str_of(x.get("SECURITY_SHORT_NAME")).trim().to_string(),
                stock_market: if stock.starts_with('6') { 1 } else { 0 },
                list_date: listed,
            });
        }
        page += 1;
    }
    Ok(out)
}

/// 腾讯批量行情过滤掉退市/未上市券（按行情时间 <09:15 判断占位）。
async fn active_only(state: &AppState, rows: Vec<Cb>) -> Vec<Cb> {
    let codes: Vec<String> = rows.iter().map(|r| r.code.clone()).collect();
    let mut quotes: Map<String, Value> = Map::new();
    let mut failed_batches: Vec<usize> = Vec::new();
    for i in (0..codes.len()).step_by(100) {
        let batch = &codes[i..(i + 100).min(codes.len())];
        let q = fetch_quotes_full(&state.http, batch).await;
        if q.is_empty() {
            failed_batches.push(i);
        } else {
            quotes.extend(q);
        }
    }
    let mut out = Vec::new();
    for (idx, r) in rows.into_iter().enumerate() {
        if failed_batches.contains(&((idx / 100) * 100)) {
            out.push(r);
            continue;
        }
        let t = quotes
            .get(&r.code)
            .and_then(|q| q.get("time"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if t.len() < 14 || &t[8..] < "091500" {
            continue;
        }
        let mut r = r;
        if let Some(n) = quotes
            .get(&r.code)
            .and_then(|q| q.get("name"))
            .and_then(Value::as_str)
        {
            if !n.is_empty() {
                r.name = n.to_string();
            }
        }
        out.push(r);
    }
    if !failed_batches.is_empty() {
        tracing::warn!(
            "转债活跃度过滤：{}/{} 批行情不可用，已保留这些批次不做时间过滤",
            failed_batches.len(),
            codes.len().div_ceil(100)
        );
    }
    out
}

/// 全市场可转债 → 正股映射（东财 clist 主源 → 东财 datacenter-web 兜底 → 同花顺兜底）。
/// 同花顺 thsdk 在 Rust 侧不可用（Q-002），前两源均为东财不同域名。
pub async fn fetch_universe(state: &AppState) -> Vec<Cb> {
    match universe_from_clist(state).await {
        Ok(rows) if !rows.is_empty() => return active_only(state, rows).await,
        Ok(_) => tracing::warn!("东财 clist 返回空列表，切东财 datacenter-web 兜底"),
        Err(e) => tracing::warn!("东财 clist 不可达，切东财 datacenter-web 兜底：{e}"),
    }
    match universe_from_datacenter(state).await {
        Ok(rows) if !rows.is_empty() => return active_only(state, rows).await,
        Ok(_) => tracing::warn!("东财 datacenter-web 兜底为空"),
        Err(e) => tracing::warn!("东财 datacenter-web 兜底失败：{e}"),
    }
    active_only(state, Vec::new()).await
}

/// 腾讯日 K：一次请求拿 640 根，[5]=手 [8]=万元。
async fn kline_tx(
    state: &AppState,
    code: &str,
    market: i64,
    beg: &str,
) -> Result<Vec<RowMap>, String> {
    let symbol = format!("{}{}", if market == 1 { "sh" } else { "sz" }, code);
    let year: i64 = beg.get(..4).and_then(|y| y.parse().ok()).unwrap_or(2008);
    let params = [
        ("_var", format!("kline_day{year}")),
        (
            "param",
            format!("{symbol},day,{year}-01-01,{}-12-31,640,", year + 1),
        ),
        ("r", "0.8205512681390605".to_string()),
    ];
    let resp = state
        .http
        .get(TX_KLINE_URL)
        .query(&params)
        .header("Referer", "https://quote.eastmoney.com/")
        .send()
        .await
        .map_err(|e| crate::error::format_reqwest_error(&e))?;
    let text = resp
        .text()
        .await
        .map_err(|e| crate::error::format_reqwest_error(&e))?;
    let start = text
        .find("={")
        .ok_or_else(|| "腾讯日K响应格式异常".to_string())?;
    let v: Value = serde_json::from_str(&text[start + 1..]).map_err(|e| e.to_string())?;
    let rows = v
        .get("data")
        .and_then(|d| d.get(&symbol))
        .and_then(|n| n.get("day"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<RowMap> = Vec::new();
    let beg_year = beg.get(..4).unwrap_or("");
    for item in rows {
        let Some(a) = item.as_array() else { continue };
        if a.len() < 9 {
            continue;
        }
        let date = a[0].as_str().unwrap_or("").replace('-', "");
        if date.get(..4).unwrap_or("") < beg_year {
            continue;
        }
        let amount = a
            .get(8)
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<f64>().ok());
        let mut r = RowMap::new();
        r.insert("date".into(), Value::from(date.clone()));
        r.insert(
            "close".into(),
            a.get(2)
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        r.insert(
            "volume".into(),
            a.get(5)
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        r.insert(
            "amount".into(),
            amount.map(|x| Value::from(x * 1e4)).unwrap_or(Value::Null),
        );
        r.insert("pct".into(), Value::Null);
        out.push(r);
    }
    // pct 由相邻收盘价补算（腾讯日 K 没有涨跌幅列）
    for i in 1..out.len() {
        let prev = out[i - 1].get("close").and_then(Value::as_f64);
        let cur = out[i].get("close").and_then(Value::as_f64);
        let pct = match (prev, cur) {
            (Some(p), Some(c)) if p != 0.0 => {
                let x = (c / p - 1.0) * 100.0;
                Some(Value::from(crate::modules::common::py_round(x, 2)))
            }
            _ => None,
        };
        out[i].insert("pct".into(), pct.unwrap_or(Value::Null));
    }
    if let Some(first) = out.first_mut() {
        first.insert("pct".into(), Value::Null);
    }
    out.retain(|r| r.get("date").and_then(Value::as_str).unwrap_or("") >= beg);
    Ok(out)
}

async fn kline_em(
    state: &AppState,
    code: &str,
    market: i64,
    beg: &str,
) -> Result<Vec<RowMap>, String> {
    let params = [
        ("secid", format!("{market}.{code}")),
        ("klt", "101".to_string()),
        ("fqt", "1".to_string()),
        ("beg", beg.to_string()),
        ("end", "20500101".to_string()),
        ("fields1", "f1,f2,f3,f4,f5,f6".to_string()),
        (
            "fields2",
            "f51,f52,f53,f54,f55,f56,f57,f58,f59,f60,f61".to_string(),
        ),
    ];
    let v = get_json(state, KLINE_URL, &params).await?;
    let klines = v
        .get("data")
        .and_then(|d| d.get("klines"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for line in klines {
        let Some(s) = line.as_str() else { continue };
        let f: Vec<&str> = s.split(',').collect();
        if f.len() < 9 {
            continue;
        }
        let p = |i: usize| f[i].trim().parse::<f64>().ok();
        let mut r = RowMap::new();
        r.insert("date".into(), Value::from(f[0].replace('-', "")));
        r.insert("close".into(), p(2).map(Value::from).unwrap_or(Value::Null));
        r.insert(
            "volume".into(),
            p(5).map(Value::from).unwrap_or(Value::Null),
        );
        r.insert(
            "amount".into(),
            p(6).map(Value::from).unwrap_or(Value::Null),
        );
        r.insert("pct".into(), p(8).map(Value::from).unwrap_or(Value::Null));
        out.push(r);
    }
    Ok(out)
}

fn em_available() -> bool {
    EM_DOWN_UNTIL
        .get()
        .map(|m| Instant::now() >= *m.lock().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or(true)
}

/// 把东财打入冷却；只有刚进入冷却时返回 true。
fn em_cooldown() -> bool {
    let m = EM_DOWN_UNTIL.get_or_init(|| Mutex::new(Instant::now()));
    let mut guard = m.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if now >= *guard {
        *guard = now + EM_COOLDOWN;
        true
    } else {
        false
    }
}

/// 单只转债日 K；腾讯优先，东财兜底（只合并腾讯缺失日期）。
pub async fn fetch_kline(state: &AppState, code: &str, market: i64, beg: &str) -> Vec<RowMap> {
    let mut rows = match kline_tx(state, code, market, beg).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(
                "转债 {code} 腾讯日线失败，切东财：{}",
                &e[..e.len().min(120)]
            );
            Vec::new()
        }
    };
    let now = crate::time::now_cn();
    let today = crate::time::today_ymd();
    let need_today = rows.is_empty()
        || rows
            .iter()
            .filter_map(|r| r.get("date").and_then(Value::as_str))
            .max()
            .unwrap_or("")
            < today.as_str();
    let hour = chrono::Timelike::hour(&now);
    if !rows.is_empty() && !(hour >= 15 && need_today) {
        return rows;
    }
    if !em_available() {
        return rows;
    }
    match kline_em(state, code, market, beg).await {
        Err(e) => {
            if em_cooldown() {
                tracing::warn!(
                    "东财日线失败，{} 秒内不再逐券重试：{}",
                    EM_COOLDOWN.as_secs(),
                    &e[..e.len().min(120)]
                );
            }
            rows
        }
        Ok(em) => {
            if rows.is_empty() {
                return em;
            }
            let have: std::collections::HashSet<String> = rows
                .iter()
                .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
                .collect();
            rows.extend(
                em.into_iter().filter(|r| {
                    !have.contains(r.get("date").and_then(Value::as_str).unwrap_or(""))
                }),
            );
            rows.sort_by_key(|r| {
                r.get("date")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            });
            rows
        }
    }
}

fn median(mut xs: Vec<f64>) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = xs.len();
    Some(if n % 2 == 1 {
        xs[n / 2]
    } else {
        (xs[n / 2 - 1] + xs[n / 2]) / 2.0
    })
}

/// 扫全市场转债，返回窗口内所有「显著放量」日。
pub async fn detect_volume(state: &AppState, days: i64) -> AppResult<Vec<RowMap>> {
    let beg = (crate::time::now_cn().date_naive() - chrono::Duration::days(FETCH_DAYS))
        .format("%Y%m%d")
        .to_string();
    let universe = fetch_universe(state).await;
    if universe.is_empty() {
        return Err(AppError::Other(
            "可转债列表为空（东财 / akshare / 同花顺三源均未拿到券），拒绝写入空池；请检查容器网络与代理设置".into(),
        ));
    }
    let now = crate::time::now_cn();
    let today = crate::time::today_ymd();
    let intraday = chrono::Timelike::hour(&now) < 15;
    let failed = Arc::new(AtomicUsize::new(0));
    let days = days.max(1) as usize;
    let st = state.clone();
    let fut = futures::stream::iter(universe.into_iter().map(|u| {
        let st = st.clone();
        let failed = failed.clone();
        let beg = beg.clone();
        let today = today.clone();
        async move {
            let rows = fetch_kline(&st, &u.code, u.market, &beg).await;
            if rows.len() <= BASE_DAYS {
                return Vec::new();
            }
            let mut out: Vec<RowMap> = Vec::new();
            let start = rows.len().saturating_sub(days);
            for idx in start..rows.len() {
                let r = &rows[idx];
                let date = r
                    .get("date")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if intraday && date >= today {
                    continue;
                }
                let Some(amount) = r.get("amount").and_then(Value::as_f64) else {
                    continue;
                };
                if amount < AMOUNT_MIN || idx < BASE_DAYS {
                    continue;
                }
                let window: Vec<Option<f64>> = rows[idx - BASE_DAYS..idx]
                    .iter()
                    .map(|x| x.get("amount").and_then(Value::as_f64))
                    .collect();
                if window.iter().any(Option::is_none) {
                    continue;
                }
                let base = median(window.into_iter().flatten().collect()).unwrap_or(0.0);
                if base <= 0.0 || amount / base < RATIO_MIN {
                    continue;
                }
                let mut row = RowMap::new();
                row.insert("date".into(), Value::from(date));
                row.insert("code".into(), Value::from(u.code.clone()));
                row.insert("name".into(), Value::from(u.name.clone()));
                row.insert("market".into(), Value::from(u.market));
                row.insert("stock_code".into(), Value::from(u.stock_code.clone()));
                row.insert("stock_name".into(), Value::from(u.stock_name.clone()));
                row.insert("stock_market".into(), Value::from(u.stock_market));
                row.insert(
                    "price".into(),
                    r.get("close").cloned().unwrap_or(Value::Null),
                );
                row.insert("pct".into(), r.get("pct").cloned().unwrap_or(Value::Null));
                row.insert("amount".into(), Value::from(amount));
                row.insert(
                    "volume".into(),
                    r.get("volume").cloned().unwrap_or(Value::Null),
                );
                row.insert(
                    "ratio".into(),
                    Value::from(crate::modules::common::py_round(amount / base, 2)),
                );
                out.push(row);
            }
            let _ = failed;
            out
        }
    }))
    .buffer_unordered(MAX_WORKERS);
    let mut events: HashMap<(String, String), RowMap> = HashMap::new();
    let mut stream = Box::pin(fut);
    while let Some(rows) = stream.next().await {
        for r in rows {
            let key = (
                r.get("date")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                r.get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            );
            events.insert(key, r);
        }
    }
    let n_failed = failed.load(Ordering::Relaxed);
    if n_failed > 0 {
        tracing::warn!("{n_failed} 只转债两个日线源均无数据（多为退市/未上市），已跳过");
    }
    let mut out: Vec<RowMap> = events.into_values().collect();
    out.sort_by(|a, b| {
        let k = |x: &RowMap| {
            (
                x.get("date")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                x.get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            )
        };
        k(a).cmp(&k(b))
    });
    Ok(out)
}

/// 凌晨补扫：重扫窗口并落库，但不读写日更 meta。
pub async fn rescan(state: &AppState, days: i64) -> AppResult<Value> {
    let rows = detect_volume(state, days).await?;
    let saved = cb_volume::save_pool(state, &rows).await?;
    cb_volume::prune(state, KEEP_DAYS).await?;
    tracing::info!("可转债放量池补扫：命中 {} 日，写入 {}", rows.len(), saved);
    Ok(json!({"status": "ok", "detected": rows.len(), "saved": saved}))
}

/// 抓一次全市场转债并落库；按 date+code 幂等。
pub async fn backfill(state: &AppState, days: i64, force: bool, init: bool) -> AppResult<Value> {
    let today = crate::time::today_ymd();
    let kind = if init { "cb_volume_init" } else { "cb_volume" };
    if !force && db::get_fetch_meta(&state.db, &today, kind).await?.is_some() {
        return Ok(json!({"status": "cached", "date": today}));
    }
    let detected = detect_volume(state, days).await;
    let rows = match detected {
        Ok(rows) => rows,
        Err(e) => {
            // init 懒补无条件盖标记，避免页面轮询打穿上游；正式日更留给当天重试。
            if init {
                let _ = db::set_fetch_meta(&state.db, &today, kind).await;
            }
            return Err(e);
        }
    };
    let saved = cb_volume::save_pool(state, &rows).await?;
    cb_volume::prune(state, KEEP_DAYS).await?;
    if init || !rows.is_empty() {
        db::set_fetch_meta(&state.db, &today, kind).await?;
    }
    if rows.is_empty() {
        if init {
            tracing::warn!("可转债放量池 {today} init 懒补空结果，已写 meta 抑制轮询");
        } else {
            tracing::warn!("可转债放量池 {today} 空结果，不写 meta，等待重试");
        }
        return Ok(json!({"status": "empty", "date": today, "detected": 0, "saved": 0}));
    }
    tracing::info!(
        "可转债放量池 {today}：命中 {} 日，写入 {saved} 行",
        rows.len()
    );
    Ok(json!({"status": "ok", "date": today, "detected": rows.len(), "saved": saved}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_matches_statistics() {
        assert_eq!(median(vec![3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(vec![4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(vec![]), None);
    }

    #[test]
    fn str_and_num_tolerate_shapes() {
        assert_eq!(str_of(Some(&json!(12))), "12");
        assert_eq!(str_of(Some(&json!(" x "))), "x");
        assert_eq!(str_of(Some(&json!(null))), "");
        assert_eq!(num(Some(&json!("1.5"))), Some(1.5));
        assert_eq!(num(Some(&json!("-"))), None);
    }
}
