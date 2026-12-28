//! 国家队持仓 ETL 抓取（对齐 `app/nationaltm/fetch.py`）。
//!
//! 数据源：东财 datacenter（十大股东/十大流通股东直连）、东财 push2his（前复权日 K）、
//! 东财 clist（全市场实时行情 → 基本面）。本地测试模式 `NATIONALTM_MOCK=true` 生成合成数据。
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use futures::StreamExt;
use rand::Rng;
use serde_json::{json, Value};

use crate::db::{self, RowMap};
use crate::error::AppResult;
use crate::state::AppState;

use super::engine::run_analysis;
use super::history_trace::get_secucode;
use super::mock::{
    cleanup_mock_if_needed, mock_generate_fundamentals, mock_generate_market_data,
    mock_generate_shareholders,
};

/// 国家队机构关键词（对齐 `fetch.SSF_KEYWORDS`）。
pub const SSF_KEYWORDS: [&str; 11] = [
    "社保",
    "梧桐树投资",
    "证金",
    "中央汇金",
    "全国社保",
    "基本养老",
    "中国证券金融",
    "社保基金",
    "汇金资管",
    "国新投资",
    "国家集成电路",
];

const EM_DATACENTER: &str = "https://datacenter.eastmoney.com/securities/api/data/get";
const KLINE_URL: &str = "https://push2his.eastmoney.com/api/qt/stock/kline/get";
fn kline_url() -> String {
    std::env::var("EASTMONEY_KLINE_URL")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| KLINE_URL.to_string())
}
const CLIST_URL: &str = "https://82.push2.eastmoney.com/api/qt/clist/get";
const CLIST_FIELDS: &str = "f1,f2,f3,f4,f5,f6,f7,f8,f9,f10,f12,f13,f14,f15,f16,f17,f18,f20,f21,f23,f24,f25,f22,f11,f62,f128,f136,f115,f152";

const HOLDER_PAUSE_INTERVAL: u64 = 80;
const DAILY_PAUSE_INTERVAL: u64 = 50;
const FUND_PAUSE_INTERVAL: u64 = 130;

struct Throttle {
    count: u64,
    resume: Option<Instant>,
    interval: u64,
}

static HOLDER_TH: LazyLock<tokio::sync::Mutex<Throttle>> = LazyLock::new(|| {
    tokio::sync::Mutex::new(Throttle {
        count: 0,
        resume: None,
        interval: HOLDER_PAUSE_INTERVAL,
    })
});
static DAILY_TH: LazyLock<tokio::sync::Mutex<Throttle>> = LazyLock::new(|| {
    tokio::sync::Mutex::new(Throttle {
        count: 0,
        resume: None,
        interval: DAILY_PAUSE_INTERVAL,
    })
});
static FUND_TH: LazyLock<tokio::sync::Mutex<Throttle>> = LazyLock::new(|| {
    tokio::sync::Mutex::new(Throttle {
        count: 0,
        resume: None,
        interval: FUND_PAUSE_INTERVAL,
    })
});

async fn throttle(
    th: &'static LazyLock<tokio::sync::Mutex<Throttle>>,
    label: &str,
    min_ms: u64,
    max_ms: u64,
) {
    let mut guard = th.lock().await;
    let now = Instant::now();
    if let Some(r) = guard.resume {
        if now < r {
            tokio::time::sleep(r - now).await;
            drop(guard);
            let ms: u64 = rand::thread_rng().gen_range(min_ms..=max_ms);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            return;
        }
    }
    guard.count += 1;
    if guard.count % guard.interval == 0 {
        let pause = rand::thread_rng().gen_range(5..=15u64);
        guard.resume = Some(now + Duration::from_secs(pause));
        tracing::info!(
            "国家队ETL: {label}接口已抓 {} 次，暂停 {pause}s",
            guard.count
        );
        tokio::time::sleep(Duration::from_secs(pause)).await;
    }
    drop(guard);
    let ms: u64 = rand::thread_rng().gen_range(min_ms..=max_ms);
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn parse_f(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn str_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// 东财 datacenter 抓取十大股东 + 十大流通股东（对齐 `_fetch_shareholders_em`）。
pub async fn fetch_shareholders_em(state: &AppState, code: &str) -> Vec<RowMap> {
    if crate::codes::is_bj_ts_code(code) {
        return Vec::new();
    }
    throttle(&HOLDER_TH, "股东", 400, 1000).await;
    let secucode = get_secucode(code);
    let mut results: Vec<RowMap> = Vec::new();
    let specs = [
        (
            "TOP10",
            "RPT_F10_EH_HOLDERS",
            "END_DATE,HOLDER_NAME,HOLD_NUM",
        ),
        (
            "TOP10_FLOAT",
            "RPT_F10_EH_FREEHOLDERS",
            "END_DATE,HOLDER_NAME,HOLD_NUM,HOLD_RATIO,HOLD_NUM_CHANGE",
        ),
    ];
    let filter = format!("(SECUCODE=\"{secucode}\")");
    for (report_type, rpt_type, sty) in specs {
        let params = [
            ("type", rpt_type),
            ("sty", sty),
            ("filter", filter.as_str()),
            ("p", "1"),
            ("ps", "50"),
            ("st", "END_DATE"),
            ("sr", "-1"),
            ("source", "SELECT_SECU_DATA"),
            ("client", "WEB"),
        ];
        let mut rows: Vec<Value> = Vec::new();
        for attempt in 0..3u64 {
            let res = async {
                let r = state
                    .http
                    .get(EM_DATACENTER)
                    .header("Referer", "https://data.eastmoney.com/")
                    .header(
                        "User-Agent",
                        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
                    )
                    .query(&params)
                    .timeout(Duration::from_secs(state.config.fetch_timeout.max(1)))
                    .send()
                    .await
                    .map_err(|e| crate::error::format_reqwest_error(&e))?;
                if r.status().as_u16() != 200 {
                    return Err(crate::error::requests_http_error(
                        r.status(),
                        r.url().as_str(),
                    ));
                }
                let data: Value = r
                    .json()
                    .await
                    .map_err(|e| crate::error::format_reqwest_error(&e))?;
                let rows = data
                    .get("result")
                    .and_then(|x| x.get("data"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                Ok::<Vec<Value>, String>(rows)
            }
            .await;
            match res {
                Ok(r) => {
                    rows = r;
                    break;
                }
                Err(e) => {
                    if attempt == 2 {
                        tracing::warn!(
                            "国家队ETL: 股东接口失败 {code} {rpt_type} err={}",
                            e.chars().take(160).collect::<String>()
                        );
                    } else {
                        tokio::time::sleep(Duration::from_millis(500 * (attempt + 1))).await;
                    }
                }
            }
        }
        for raw in &rows {
            let holder = str_of(raw.get("HOLDER_NAME")).trim().to_string();
            if holder.is_empty() {
                continue;
            }
            let hold = parse_f(raw.get("HOLD_NUM")).unwrap_or(0.0) / 10000.0;
            let ratio = match raw.get("HOLD_RATIO") {
                None | Some(Value::Null) => 0.0,
                Some(Value::String(s)) if s.is_empty() || s == "-" => 0.0,
                Some(v) => parse_f(Some(v)).unwrap_or(0.0),
            };
            let chg = match raw.get("HOLD_NUM_CHANGE") {
                None | Some(Value::Null) => 0.0,
                Some(Value::String(s)) if s.is_empty() || s == "-" || s == "不变" => 0.0,
                Some(v) => parse_f(Some(v)).unwrap_or(0.0) / 10000.0,
            };
            let end_raw: String = str_of(raw.get("END_DATE")).chars().take(10).collect();
            if end_raw.is_empty() {
                continue;
            }
            let end_date = end_raw.replace('-', "");
            if end_date.len() != 8 || !end_date.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let mut m = RowMap::new();
            m.insert("ts_code".into(), Value::from(code));
            m.insert("ann_date".into(), Value::from(end_date.as_str()));
            m.insert("end_date".into(), Value::from(end_date.as_str()));
            m.insert("report_type".into(), Value::from(report_type));
            m.insert("holder_name".into(), Value::from(holder.as_str()));
            m.insert("hold_amount".into(), json!(hold));
            m.insert("hold_ratio".into(), json!(ratio));
            m.insert("chg_amount".into(), json!(chg));
            m.insert("rank".into(), json!(0));
            results.push(m);
        }
    }
    // 去重（ts_code, holder_name, end_date, report_type）
    let mut seen: HashSet<(String, String, String, String)> = HashSet::new();
    let mut deduped: Vec<RowMap> = Vec::new();
    for r in results {
        let key = (
            r.get("ts_code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            r.get("holder_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            r.get("end_date")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            r.get("report_type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        );
        if seen.insert(key) {
            deduped.push(r);
        }
    }
    deduped
}

fn contains_ssf_keyword(name: &str) -> bool {
    SSF_KEYWORDS.iter().any(|k| name.contains(k))
}

/// 批量抓取股东数据并 upsert 入库，返回命中机构数（对齐 `save_shareholders`）。
pub async fn save_shareholders(
    state: &AppState,
    codes: &[String],
    workers: usize,
) -> AppResult<i64> {
    let codes: Vec<String> = codes
        .iter()
        .filter(|c| !crate::codes::is_bj_ts_code(c))
        .cloned()
        .collect();
    if codes.is_empty() {
        return Ok(0);
    }
    if state.config.nationaltm_mock {
        tracing::info!("国家队ETL: [MOCK] 股东数据生成 {} 只股票", codes.len());
        let rows = mock_generate_shareholders(&codes, 4);
        db::upsert_many(
            &state.db,
            "nt_shareholders",
            &rows,
            &["ts_code", "holder_name", "end_date", "report_type"],
        )
        .await?;
        tracing::info!("国家队ETL: [MOCK] 股东数据写入 {} 条", rows.len());
        let distinct: HashSet<&str> = rows
            .iter()
            .filter_map(|r| r.get("ts_code").and_then(Value::as_str))
            .collect();
        return Ok(distinct.len() as i64);
    }

    let code_list: Vec<String> = codes.to_vec();
    let state_ref = state.clone();
    let mut stream = futures::stream::iter(code_list)
        .map(|code| {
            let st = state_ref.clone();
            async move { (code.clone(), fetch_shareholders_em(&st, &code).await) }
        })
        .buffer_unordered(workers.max(1));
    let mut count = 0i64;
    while let Some((code, rows)) = stream.next().await {
        if rows.is_empty() {
            continue;
        }
        let filtered: Vec<RowMap> = rows
            .into_iter()
            .filter(|r| {
                r.get("holder_name")
                    .and_then(Value::as_str)
                    .map(contains_ssf_keyword)
                    .unwrap_or(false)
            })
            .collect();
        if filtered.is_empty() {
            continue;
        }
        let mut seen: HashSet<(String, String, String, String)> = HashSet::new();
        let mut unique_rows: Vec<RowMap> = Vec::new();
        for r in filtered {
            let key = (
                r.get("ts_code")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                r.get("holder_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                r.get("end_date")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                r.get("report_type")
                    .and_then(Value::as_str)
                    .unwrap_or("TOP10")
                    .to_string(),
            );
            if seen.insert(key) {
                unique_rows.push(r);
            }
        }
        match db::upsert_many(
            &state.db,
            "nt_shareholders",
            &unique_rows,
            &["ts_code", "holder_name", "end_date", "report_type"],
        )
        .await
        {
            Ok(_) => {
                count += 1;
                tracing::info!("国家队ETL: 股东数据 {code} → {} 条命中", unique_rows.len());
            }
            Err(e) => {
                tracing::warn!(
                    "国家队ETL: 股东抓取失败 code={code} err={}",
                    e.message().chars().take(200).collect::<String>()
                );
            }
        }
    }
    Ok(count)
}

/// 抓取单只股票的前复权日 K 线（对齐 `_fetch_daily_kline_akshare`）。
pub async fn fetch_daily_kline(state: &AppState, code: &str) -> Option<Vec<RowMap>> {
    fetch_daily_kline_full(state, code, false).await
}

pub async fn fetch_daily_kline_full(
    state: &AppState,
    code: &str,
    full: bool,
) -> Option<Vec<RowMap>> {
    if crate::codes::is_bj_code(code) {
        return None;
    }
    throttle(&DAILY_TH, "日K线", 500, 1200).await;
    let last = if full {
        None
    } else {
        db::fetch_scalar_str(
            &state.db,
            "SELECT MAX(trade_date) FROM nt_market_data WHERE ts_code = ?",
            &[db::DbVal::text(code)],
        )
        .await
        .ok()
        .flatten()
    };
    let first = if full {
        db::fetch_scalar_str(
            &state.db,
            "SELECT MIN(trade_date) FROM nt_market_data WHERE ts_code = ?",
            &[db::DbVal::text(code)],
        )
        .await
        .ok()
        .flatten()
    } else {
        None
    };
    let today = crate::time::now_cn().format("%Y%m%d").to_string();
    let mut default_start = "20200101".to_string();
    if full {
        if let Some(f) = first.filter(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit())) {
            if f < default_start {
                default_start = f;
            }
        }
    }
    let start = match last.filter(|s| !s.is_empty()) {
        Some(l) => match chrono::NaiveDate::parse_from_str(&l, "%Y%m%d") {
            Ok(d) => (d + chrono::Duration::days(1)).format("%Y%m%d").to_string(),
            Err(_) => return None,
        },
        None => default_start,
    };
    if start > today {
        return Some(Vec::new());
    }
    let market_code = if code.starts_with('6') { 1 } else { 0 };
    let secid = format!("{market_code}.{code}");
    let params = [
        ("fields1", "f1,f2,f3,f4,f5,f6".to_string()),
        (
            "fields2",
            "f51,f52,f53,f54,f55,f56,f57,f58,f59,f60,f61,f116".to_string(),
        ),
        ("ut", "7eea3edcaed734bea9cbfc24409ed989".to_string()),
        ("klt", "101".to_string()),
        ("fqt", "0".to_string()),
        ("secid", secid),
        ("beg", start),
        ("end", today),
    ];
    let resp = state
        .http
        .get(kline_url())
        .header("Referer", "https://quote.eastmoney.com/")
        .query(&params)
        .timeout(Duration::from_secs(state.config.fetch_timeout.max(1)))
        .send()
        .await;
    let Ok(resp) = resp else {
        tracing::warn!("国家队ETL: 日K抓取异常 code={code}");
        return None;
    };
    let Ok(data) = resp.json::<Value>().await else {
        tracing::warn!("国家队ETL: 日K解析异常 code={code}");
        return None;
    };
    let klines = data
        .get("data")
        .and_then(|d| d.get("klines"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if klines.is_empty() {
        return Some(Vec::new());
    }
    let mut rows: Vec<RowMap> = Vec::new();
    for item in klines {
        let Some(s) = item.as_str() else { continue };
        let parts: Vec<&str> = s.split(',').collect();
        if parts.len() < 7 {
            continue;
        }
        let trade_date = parts[0].replace('-', "");
        let p = |i: usize| parts[i].parse::<f64>();
        let (Ok(open), Ok(close), Ok(high), Ok(low), Ok(volume), Ok(amount)) =
            (p(1), p(2), p(3), p(4), p(5), p(6))
        else {
            continue;
        };
        let mut m = RowMap::new();
        m.insert("ts_code".into(), Value::from(code));
        m.insert("trade_date".into(), Value::from(trade_date));
        m.insert("open".into(), json!(open));
        m.insert("close".into(), json!(close));
        m.insert("high".into(), json!(high));
        m.insert("low".into(), json!(low));
        m.insert("volume".into(), json!(volume));
        m.insert("amount".into(), json!(amount));
        rows.push(m);
    }
    Some(rows)
}

/// 批量抓取日 K 线并 upsert 入库，返回成功抓取的票数（对齐 `save_daily_kline`）。
pub async fn save_daily_kline(state: &AppState, codes: &[String]) -> AppResult<i64> {
    save_daily_kline_full(state, codes, false).await
}

pub async fn save_daily_kline_full(
    state: &AppState,
    codes: &[String],
    full: bool,
) -> AppResult<i64> {
    let codes: Vec<String> = codes
        .iter()
        .filter(|c| !crate::codes::is_bj_ts_code(c))
        .cloned()
        .collect();
    if codes.is_empty() {
        return Ok(0);
    }
    if !full && super::nt_kline_mode(state).await != "raw" {
        tracing::info!(
            "国家队ETL: nt_market_data 仍在迁移（口径={}），跳过日K增量写入",
            super::nt_kline_mode(state).await
        );
        return Ok(0);
    }
    if state.config.nationaltm_mock {
        tracing::info!("国家队ETL: [MOCK] 日K线生成 {} 只股票", codes.len());
        let rows = mock_generate_market_data(&codes);
        db::upsert_many(
            &state.db,
            "nt_market_data",
            &rows,
            &["ts_code", "trade_date"],
        )
        .await?;
        tracing::info!("国家队ETL: [MOCK] 日K线写入 {} 条", rows.len());
        return Ok(codes.len() as i64);
    }
    let state_ref = state.clone();
    let mut stream = futures::stream::iter(codes)
        .map(move |code| {
            let st = state_ref.clone();
            async move {
                let rows = fetch_daily_kline_full(&st, &code, full).await;
                (code, rows)
            }
        })
        .buffer_unordered(2);
    let mut success = 0i64;
    while let Some((code, rows)) = stream.next().await {
        let Some(rows) = rows else { continue };
        if rows.is_empty() {
            continue;
        }
        let res = if full {
            db::replace_rows(
                &state.db,
                "DELETE FROM nt_market_data WHERE ts_code = ?",
                &[db::DbVal::text(&code)],
                "nt_market_data",
                &rows,
                &["ts_code", "trade_date"],
            )
            .await
            .map(|_| ())
        } else {
            db::upsert_many(
                &state.db,
                "nt_market_data",
                &rows,
                &["ts_code", "trade_date"],
            )
            .await
            .map(|_| ())
        };
        match res {
            Ok(()) => {
                let code6 = code.split('.').next().unwrap_or(&code).to_string();
                if let Err(e) =
                    crate::factor::sync_adj_factor(&state.http, &state.db, &code6, true).await
                {
                    tracing::warn!(
                        "国家队ETL: 日K写入后同步复权因子失败 {code}: {}",
                        e.message().chars().take(120).collect::<String>()
                    );
                }
                success += 1;
            }
            Err(e) => tracing::warn!("国家队ETL: 日K写入异常 code={code} err={}", e.message()),
        }
    }
    Ok(success)
}

/// 全量重抓国家队日K为不复权原始价（对齐 `refetch_raw_kline`）。
pub async fn refetch_raw_kline(state: &AppState, codes: Option<Vec<String>>) -> AppResult<Value> {
    let opts = crate::modules::data_admin::price_migrate::NtMigrateOptions {
        codes: codes.map(|cs| {
            cs.into_iter()
                .filter(|c| !crate::codes::is_bj_ts_code(c))
                .collect()
        }),
        workers: 3,
        drop_failed_after: Some(3),
        ..Default::default()
    };
    Ok(crate::modules::data_admin::price_migrate::migrate_nt(state, &opts).await)
}

/// 东财全市场实时行情（akshare `stock_zh_a_spot_em` 的等价直连），返回 code → 行。
async fn fetch_spot_map(state: &AppState) -> Option<HashMap<String, Value>> {
    let base = [
        ("pz", "100"),
        ("po", "1"),
        ("np", "1"),
        ("ut", "bd1d9ddb04089700cf9c27f6f7426281"),
        ("fltt", "2"),
        ("invt", "2"),
        ("fid", "12"),
        ("fs", "m:0 t:6,m:0 t:80,m:1 t:2,m:1 t:23,m:0 t:81 s:2048"),
        ("fields", CLIST_FIELDS),
    ];
    let mut all: Vec<Value> = Vec::new();
    let mut total_pages: i64 = 1;
    let mut page: i64 = 1;
    while page <= total_pages {
        let mut params: Vec<(String, String)> = base
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        params.push(("pn".to_string(), page.to_string()));
        let resp = state
            .http
            .get(CLIST_URL)
            .header("Referer", "https://quote.eastmoney.com/")
            .query(&params)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .ok()?
            .json::<Value>()
            .await
            .ok()?;
        let diff = resp
            .get("data")
            .and_then(|d| d.get("diff"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if page == 1 {
            if diff.is_empty() {
                return Some(HashMap::new());
            }
            let total = resp
                .get("data")
                .and_then(|d| d.get("total"))
                .and_then(Value::as_i64)
                .unwrap_or(diff.len() as i64);
            total_pages = (total + diff.len() as i64 - 1) / diff.len() as i64;
        }
        all.extend(diff);
        page += 1;
        if page <= total_pages {
            let ms: u64 = rand::thread_rng().gen_range(500..=1500);
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }
    let mut map: HashMap<String, Value> = HashMap::new();
    for row in all {
        let c = str_of(row.get("f12")).trim().to_string();
        if !c.is_empty() {
            map.insert(c, row);
        }
    }
    Some(map)
}

fn parse_spot_num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Null => None,
        Value::String(s) if s.is_empty() || s == "-" => None,
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// 批量抓取基本面数据并 upsert 入库，返回成功抓取的票数（对齐 `save_fundamentals`）。
pub async fn save_fundamentals(state: &AppState, codes: &[String]) -> AppResult<i64> {
    let codes: Vec<String> = codes
        .iter()
        .filter(|c| !crate::codes::is_bj_ts_code(c))
        .cloned()
        .collect();
    if codes.is_empty() {
        return Ok(0);
    }
    if state.config.nationaltm_mock {
        tracing::info!("国家队ETL: [MOCK] 基本面生成 {} 只股票", codes.len());
        let rows = mock_generate_fundamentals(&codes);
        for r in &rows {
            db::upsert_row(&state.db, "nt_stock_fundamentals", r, &["ts_code"]).await?;
        }
        tracing::info!("国家队ETL: [MOCK] 基本面写入 {} 条", rows.len());
        return Ok(codes.len() as i64);
    }
    if codes.is_empty() {
        return Ok(0);
    }
    throttle(&FUND_TH, "基本面", 300, 800).await;
    let Some(spot) = fetch_spot_map(state).await else {
        tracing::warn!("国家队ETL: 基本面全市场快照失败");
        return Ok(0);
    };
    if spot.is_empty() {
        tracing::warn!("国家队ETL: 基本面全市场快照为空");
        return Ok(0);
    }
    let today = crate::time::now_cn().format("%Y%m%d").to_string();
    let mut rows: Vec<RowMap> = Vec::new();
    for code in &codes {
        let c = code.trim();
        let Some(r) = spot.get(c) else { continue };
        let Some(curr) = parse_spot_num(r.get("f2")) else {
            continue;
        };
        // 源：`_parse_spot_num(总市值) or _parse_spot_num(流通市值)`，0.0 也会回退
        let total_mv = parse_spot_num(r.get("f20"))
            .filter(|v| *v != 0.0)
            .or_else(|| parse_spot_num(r.get("f21")));
        let pe = parse_spot_num(r.get("f9"));
        let pb = parse_spot_num(r.get("f23"));
        let opt = |v: Option<f64>| v.map(Value::from).unwrap_or(Value::Null);
        let mut m = RowMap::new();
        m.insert("ts_code".into(), Value::from(c));
        m.insert("curr_price".into(), json!(curr));
        m.insert("total_mv".into(), opt(total_mv));
        m.insert("pe_ttm".into(), opt(pe));
        m.insert("pe_dyn".into(), opt(pe));
        m.insert("pb".into(), opt(pb));
        for k in [
            "roe",
            "revenue_growth",
            "net_profit_growth",
            "gross_margin",
            "net_margin",
            "div_rate",
        ] {
            m.insert(k.to_string(), Value::Null);
        }
        m.insert("update_date".into(), Value::from(today.as_str()));
        rows.push(m);
    }
    if rows.is_empty() {
        return Ok(0);
    }
    for r in &rows {
        db::upsert_row(&state.db, "nt_stock_fundamentals", r, &["ts_code"]).await?;
    }
    Ok(rows.len() as i64)
}

/// 待抓取的股票代码列表（`stock_list` 全量，对齐 `get_target_codes`）。
pub async fn get_target_codes(state: &AppState) -> Vec<String> {
    db::fetch_all(&state.db, "SELECT code FROM stock_list ORDER BY code", &[])
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .filter(|c| !crate::codes::is_bj_code(c))
        .collect()
}

/// 有国家队持仓的股票代码（`nt_shareholders` 去重，对齐 `_get_nt_target_codes`）。
pub async fn get_nt_target_codes(state: &AppState) -> Vec<String> {
    db::fetch_all(
        &state.db,
        "SELECT DISTINCT ts_code FROM nt_shareholders",
        &[],
    )
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| r.get("ts_code").and_then(Value::as_str).map(str::to_string))
    .filter(|c| !crate::codes::is_bj_ts_code(c))
    .collect()
}

/// 完整 ETL：股东 → 日K → 基本面 → 分析引擎（对齐 `sync_all`）。
pub async fn sync_all(state: &AppState) -> AppResult<Value> {
    tracing::info!(
        "国家队ETL: 开始全量同步 [mode={}]",
        if state.config.nationaltm_mock {
            "MOCK"
        } else {
            "LIVE"
        }
    );
    let today = crate::time::now_cn().format("%Y%m%d").to_string();
    if let Some(p) = cleanup_mock_if_needed(state).await {
        tracing::info!("国家队ETL: 同步前已清理 mock 样品数据 {}", p["deleted"]);
    }
    let codes = get_target_codes(state).await;
    tracing::info!("国家队ETL: 目标股票池 {} 只", codes.len());
    let nt_hit = save_shareholders(state, &codes, 8).await?;
    tracing::info!("国家队ETL: 股东数据完成，命中 {nt_hit} 只");
    let target_codes = get_nt_target_codes(state).await;
    tracing::info!("国家队ETL: 开始抓日K线，目标 {} 只", target_codes.len());
    let kline_ok = save_daily_kline(state, &target_codes).await?;
    tracing::info!("国家队ETL: 日K线完成，成功 {kline_ok} 只");
    tracing::info!("国家队ETL: 开始抓基本面");
    let fund_ok = save_fundamentals(state, &target_codes).await?;
    tracing::info!("国家队ETL: 基本面完成，成功 {fund_ok} 只");
    tracing::info!("国家队ETL: 开始分析引擎");
    run_analysis(state).await?;
    tracing::info!("国家队ETL: 分析完成");
    Ok(json!({
        "date": today,
        "target_codes": codes.len(),
        "nt_hit": nt_hit,
        "kline_ok": kline_ok,
        "fund_ok": fund_ok,
    }))
}

/// 增量同步：仅日K + 基本面 + 分析引擎（对齐 `sync_incremental`）。
pub async fn sync_incremental(state: &AppState) -> AppResult<Value> {
    if super::nt_kline_mode(state).await != "raw" {
        tracing::info!("国家队ETL: 增量同步跳过（nt_market_data 口径迁移中）");
        return Ok(json!({"skipped": true, "reason": "nt_market_data 价格口径迁移中"}));
    }
    if let Some(p) = cleanup_mock_if_needed(state).await {
        tracing::info!("国家队ETL: 增量同步前已清理 mock 样品数据 {}", p["deleted"]);
    }
    let target = get_nt_target_codes(state).await;
    if target.is_empty() {
        return Ok(json!({"skipped": true, "reason": "无国家队持仓股票"}));
    }
    let kline_ok = save_daily_kline(state, &target).await?;
    let fund_ok = save_fundamentals(state, &target).await?;
    run_analysis(state).await?;
    Ok(json!({
        "date": crate::time::now_cn().format("%Y%m%d").to_string(),
        "kline_ok": kline_ok,
        "fund_ok": fund_ok,
        "total_codes": target.len(),
    }))
}

/// 生成测试用合成数据（股东 + 日K + 基本面 + 分析，无需网络，对齐 `generate_test_data`）。
pub async fn generate_test_data(state: &AppState) -> AppResult<Value> {
    tracing::info!("国家队ETL: 开始生成测试数据");
    super::init_nt_kline_mode(state).await;
    let today = crate::time::now_cn().format("%Y%m%d").to_string();
    let test_codes: Vec<String> = super::mock::MOCK_STOCKS
        .iter()
        .map(|(c, _)| c.to_string())
        .collect();
    let rows_sh = mock_generate_shareholders(&test_codes, 4);
    db::upsert_many(
        &state.db,
        "nt_shareholders",
        &rows_sh,
        &["ts_code", "holder_name", "end_date", "report_type"],
    )
    .await?;
    tracing::info!("国家队ETL: [TEST] 股东数据写入 {} 条", rows_sh.len());
    let rows_kl = mock_generate_market_data(&test_codes);
    db::upsert_many(
        &state.db,
        "nt_market_data",
        &rows_kl,
        &["ts_code", "trade_date"],
    )
    .await?;
    tracing::info!("国家队ETL: [TEST] 日K线写入 {} 条", rows_kl.len());
    let rows_fund = mock_generate_fundamentals(&test_codes);
    for r in &rows_fund {
        db::upsert_row(&state.db, "nt_stock_fundamentals", r, &["ts_code"]).await?;
    }
    tracing::info!("国家队ETL: [TEST] 基本面写入 {} 条", rows_fund.len());
    run_analysis(state).await?;
    tracing::info!("国家队ETL: [TEST] 分析完成");
    Ok(json!({
        "date": today,
        "mode": "test",
        "stock_count": test_codes.len(),
        "shareholder_rows": rows_sh.len(),
        "kline_rows": rows_kl.len(),
        "fund_rows": rows_fund.len(),
    }))
}
