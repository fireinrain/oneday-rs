//! 板块资金流向：每日快照抓取与多周期累计排行，兼大盘实时资金流、创业板权重、成交额榜、榜单历史。
//!
//! 对齐 `app/fundflow.py` 与 `app/routers/fundflow.py`。上游均为直连 HTTP（不依赖代理池）。
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::{AppError, AppResult};
use crate::extract::{ApiJson, ApiQuery};
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;
use crate::store;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/ff/realtime-flow", get(realtime_flow))
        .route("/api/ff/dates", get(dates))
        .route("/api/ff/board", get(board))
        .route("/api/ff/history", get(history))
        .route("/api/ff/fetch", post(fetch))
        .route("/api/ff/import", post(import_history))
        .route("/api/ff/cyb-weight-top", get(cyb_weight_top))
        .route("/api/ff/market-amount-top", get(market_amount_top))
        .route("/api/ff/rank-days", get(rank_days_route))
        .route("/api/ff/rank-history", get(rank_history_route))
}

const CLIST: &str = "https://push2delay.eastmoney.com/api/qt/clist/get";
const CLIST_PUSH2: &str = "https://push2.eastmoney.com/api/qt/clist/get";
const ULIST: &str = "https://push2delay.eastmoney.com/api/qt/ulist.np/get";
const ULIST_PUSH2: &str = "https://push2.eastmoney.com/api/qt/ulist.np/get";
const SINA_RANK: &str =
    "https://vip.stock.finance.sina.com.cn/quotes_service/api/json_v2.php/Market_Center.getHQNodeData";
const FFLOW_KLINE: &str = "http://push2.eastmoney.com/api/qt/stock/fflow/kline/get";
const FFLOW_KLINE_EM: &str = "https://emdatah5.eastmoney.com/dc/ZJLX/getZJLKXData";
const UT: &str = "b2884a393a59ad64002292a3e90d46a5";
const FIELDS: &str = "f12,f14,f2,f3,f62,f184,f66,f69,f72,f75,f78,f81,f84,f164,f165,f174,f175";
const CNI_SAMPLE: &str = "https://www.cnindex.com.cn/sample-detail/detail";
const CYB_INDEX: &str = "399006";
const CLS_URL: &str = "https://x-quote.cls.cn/web_quote/plate/plate_list";
const CLS_SIGN: &str = "ef1ec7886be706a0b722d7e7bf3c0054";
const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";

fn fl(v: Option<&Value>, mult: f64) -> Option<f64> {
    match v? {
        Value::Null => None,
        Value::String(s) if s.is_empty() || s == "-" => None,
        Value::String(s) => s.parse::<f64>().ok().map(|x| x * mult),
        Value::Number(n) => n.as_f64().map(|x| x * mult),
        _ => None,
    }
}

fn round_to(x: f64, digits: i32) -> f64 {
    crate::modules::common::py_round(x, digits)
}

fn fmt_date(v: &Value) -> String {
    v.as_str().map(str::to_string).unwrap_or_default()
}

pub fn market_status() -> &'static str {
    crate::modules::watch::market_status()
}

/// 当前可抓到快照的最新交易日（工作日 15:20 后取当日，否则最近工作日）。
pub fn latest_trading_date() -> String {
    use chrono::{Datelike, Timelike};
    let bj = crate::time::now_cn();
    let cur = bj.format("%Y%m%d").to_string();
    if bj.weekday().num_days_from_monday() < 5
        && (bj.hour() > 15 || (bj.hour() == 15 && bj.minute() >= 20))
    {
        return cur;
    }
    let mut d = bj.date_naive() - chrono::Duration::days(1);
    while d.weekday().num_days_from_monday() >= 5 {
        d -= chrono::Duration::days(1);
    }
    d.format("%Y%m%d").to_string()
}

// ---------------------------------------------------------------- HTTP 辅助
async fn get_json(
    state: &AppState,
    url: &str,
    params: &[(String, String)],
    referer: &str,
    tries: usize,
) -> Result<Value, String> {
    let mut last = String::new();
    for i in 0..tries.max(1) {
        let res = async {
            let r = state
                .http
                .get(url)
                .query(params)
                .header("User-Agent", UA)
                .header("Referer", referer)
                .timeout(Duration::from_secs(state.config.fetch_timeout))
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
                tokio::time::sleep(Duration::from_millis(1500 * (i as u64 + 1))).await;
            }
        }
    }
    Err(last)
}

// ---------------------------------------------------------------- 熔断 / 源冷却
struct Breaker {
    fails: i64,
    open_until: Option<Instant>,
}
fn breaker_state() -> &'static Mutex<Breaker> {
    static B: OnceLock<Mutex<Breaker>> = OnceLock::new();
    B.get_or_init(|| {
        Mutex::new(Breaker {
            fails: 0,
            open_until: None,
        })
    })
}

pub fn breaker_status() -> Value {
    let g = breaker_state().lock().unwrap_or_else(|e| e.into_inner());
    let left = g
        .open_until
        .map(|t| t.saturating_duration_since(Instant::now()).as_secs_f64())
        .unwrap_or(0.0);
    json!({"state": if left > 0.0 {"open"} else {"closed"}, "fails": g.fails, "retry_in": round_to(left, 1)})
}

fn breaker_allow(state: &AppState) -> bool {
    let mut g = breaker_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = g.open_until {
        if t > Instant::now() {
            return false;
        }
        g.open_until = None;
        g.fails = state.config.ff_breaker_fails - 1;
    }
    true
}
fn breaker_success() {
    let mut g = breaker_state().lock().unwrap_or_else(|e| e.into_inner());
    g.fails = 0;
    g.open_until = None;
}
fn breaker_failure(state: &AppState) {
    let mut g = breaker_state().lock().unwrap_or_else(|e| e.into_inner());
    g.fails += 1;
    if g.fails >= state.config.ff_breaker_fails {
        g.open_until =
            Some(Instant::now() + Duration::from_secs_f64(state.config.ff_breaker_cooldown));
        tracing::warn!(
            "资金流熔断打开：连续失败 {} 次，冷却 {:.0}s",
            g.fails,
            state.config.ff_breaker_cooldown
        );
    }
}

/// 上游源冷却（300s）。
fn src_down() -> &'static Mutex<HashMap<String, Instant>> {
    static S: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}
fn src_ok(name: &str) -> bool {
    let g = src_down().lock().unwrap_or_else(|e| e.into_inner());
    g.get(name).map(|t| *t <= Instant::now()).unwrap_or(true)
}
fn src_fail(name: &str) {
    let mut g = src_down().lock().unwrap_or_else(|e| e.into_inner());
    tracing::warn!("行情源 {name} 不可用，5 分钟内不再尝试");
    g.insert(name.to_string(), Instant::now() + Duration::from_secs(300));
}
fn src_up(name: &str) {
    let mut g = src_down().lock().unwrap_or_else(|e| e.into_inner());
    g.remove(name);
}

// ---------------------------------------------------------------- 板块资金快照
async fn fetch_sector_snapshot(state: &AppState) -> Vec<RowMap> {
    let mut out: Vec<RowMap> = Vec::new();
    for (biz, fs) in [
        ("industry", "m:90+t:2+f:!50"),
        ("concept", "m:90+t:3+f:!50"),
    ] {
        let rows = fetch_sector_one(state, biz, fs).await;
        match rows {
            Ok(mut r) => out.append(&mut r),
            Err(e) => {
                tracing::warn!("板块资金 {biz} 抓取失败：{}", &e[..e.len().min(150)]);
                return Vec::new();
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    out
}

async fn fetch_sector_one(state: &AppState, biz: &str, fs: &str) -> Result<Vec<RowMap>, String> {
    let mut rows: Vec<RowMap> = Vec::new();
    let mut page = 1i64;
    loop {
        let params = vec![
            ("pn".to_string(), page.to_string()),
            ("pz".to_string(), "100".to_string()),
            ("po".to_string(), "1".to_string()),
            ("np".to_string(), "1".to_string()),
            ("fltt".to_string(), "2".to_string()),
            ("invt".to_string(), "2".to_string()),
            ("fid".to_string(), "f62".to_string()),
            ("ut".to_string(), UT.to_string()),
            ("fs".to_string(), fs.to_string()),
            ("fields".to_string(), FIELDS.to_string()),
        ];
        let v = get_json(state, CLIST, &params, "https://data.eastmoney.com/", 2).await?;
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        let diff = data
            .get("diff")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut batch = 0usize;
        for row in &diff {
            let code = row
                .get("f12")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if code.is_empty() {
                continue;
            }
            batch += 1;
            rows.push(Map::from_iter([
                ("biz".to_string(), Value::from(biz)),
                ("code".to_string(), Value::from(code)),
                (
                    "name".to_string(),
                    Value::from(row.get("f14").and_then(Value::as_str).unwrap_or("")),
                ),
                ("index_price".to_string(), opt(fl(row.get("f2"), 1.0))),
                ("pct".to_string(), opt(fl(row.get("f3"), 1.0))),
                ("main_net".to_string(), opt(fl(row.get("f62"), 1.0))),
                ("main_ratio".to_string(), opt(fl(row.get("f184"), 1.0))),
                ("super_net".to_string(), opt(fl(row.get("f66"), 1.0))),
                ("big_net".to_string(), opt(fl(row.get("f72"), 1.0))),
                ("mid_net".to_string(), opt(fl(row.get("f78"), 1.0))),
                ("small_net".to_string(), opt(fl(row.get("f84"), 1.0))),
                ("net_5d".to_string(), opt(fl(row.get("f164"), 1.0))),
                ("net_10d".to_string(), opt(fl(row.get("f174"), 1.0))),
            ]));
        }
        if batch < 100 || page >= 12 {
            break;
        }
        page += 1;
    }
    Ok(rows)
}

fn opt(v: Option<f64>) -> Value {
    v.map(Value::from).unwrap_or(Value::Null)
}

async fn fetch_sector_snapshot_cls(state: &AppState) -> Vec<RowMap> {
    let mut out: Vec<RowMap> = Vec::new();
    for (biz, t) in [("industry", "industry"), ("concept", "concept")] {
        let params = vec![
            ("app".to_string(), "CailianpressWeb".to_string()),
            ("os".to_string(), "web".to_string()),
            ("page".to_string(), "20".to_string()),
            ("rever".to_string(), "1".to_string()),
            ("sv".to_string(), "8.4.6".to_string()),
            ("type".to_string(), t.to_string()),
            ("way".to_string(), "change".to_string()),
            ("sign".to_string(), CLS_SIGN.to_string()),
        ];
        match get_json(state, CLS_URL, &params, "https://www.cls.cn/", 2).await {
            Ok(v) => {
                for row in v
                    .get("data")
                    .and_then(|d| d.get("plate_data"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    let code = row
                        .get("secu_code")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if code.is_empty() {
                        continue;
                    }
                    out.push(Map::from_iter([
                        ("biz".to_string(), Value::from(biz)),
                        ("code".to_string(), Value::from(code)),
                        (
                            "name".to_string(),
                            Value::from(row.get("secu_name").and_then(Value::as_str).unwrap_or("")),
                        ),
                        ("index_price".to_string(), Value::Null),
                        (
                            "pct".to_string(),
                            opt(fl(row.get("change"), 1.0).map(|x| x * 100.0)),
                        ),
                        (
                            "main_net".to_string(),
                            opt(fl(row.get("main_fund_diff"), 1.0)),
                        ),
                        ("main_ratio".to_string(), Value::Null),
                        ("super_net".to_string(), Value::Null),
                        ("big_net".to_string(), Value::Null),
                        ("mid_net".to_string(), Value::Null),
                        ("small_net".to_string(), Value::Null),
                        ("net_5d".to_string(), Value::Null),
                        ("net_10d".to_string(), Value::Null),
                    ]));
                }
            }
            Err(e) => tracing::warn!("财联社板块资金 {biz} 抓取失败：{e}"),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    out
}

// ---------------------------------------------------------------- 实时资金流
async fn fetch_realtime_flow(state: &AppState) -> AppResult<Value> {
    if !breaker_allow(state) {
        let st = breaker_status();
        return Err(AppError::Other(format!(
            "资金流熔断打开，冷却剩余 {}s",
            st.get("retry_in").and_then(Value::as_f64).unwrap_or(0.0)
        )));
    }
    let params = vec![
        ("secid".to_string(), "1.000001".to_string()),
        ("secid2".to_string(), "0.399001".to_string()),
        ("klt".to_string(), "1".to_string()),
        ("lmt".to_string(), "0".to_string()),
        ("fields1".to_string(), "f1,f2,f3,f7".to_string()),
        ("fields2".to_string(), "f51,f52,f53,f54,f55,f56".to_string()),
        ("ut".to_string(), UT.to_string()),
    ];
    let budget = Duration::from_secs_f64(state.config.ff_fetch_budget);
    // 对齐源 `fundflow.fetch_realtime_flow`：经 proxy_pool.fetch_capital_flow
    // 先直连 emdatah5 / push2，再走 cn socks5 代理节点。
    let urls = [FFLOW_KLINE_EM, FFLOW_KLINE];
    let headers = [
        ("User-Agent", UA),
        ("Referer", "https://data.eastmoney.com/"),
    ];
    let fetched = tokio::time::timeout(
        budget,
        crate::proxy_pool::fetch_capital_flow(state, &urls, &params, &headers),
    )
    .await;
    let data = match fetched {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            tracing::warn!("资金流分时抓取失败：{e}");
            breaker_failure(state);
            return Err(AppError::bad_gateway("资金流分时抓取失败"));
        }
        Err(_) => {
            tracing::warn!("资金流分时抓取超时");
            breaker_failure(state);
            return Err(AppError::bad_gateway("资金流分时抓取失败"));
        }
    };
    breaker_success();
    let mut rows: Vec<Value> = Vec::new();
    for line in data
        .get("klines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let Some(s) = line.as_str() else { continue };
        let parts: Vec<&str> = s.split(',').collect();
        if parts.len() < 6 {
            continue;
        }
        let p = |i: usize| parts[i].parse::<f64>().ok();
        rows.push(json!({
            "time": parts[0],
            "main": p(1), "small": p(2), "mid": p(3), "large": p(4), "super": p(5),
        }));
    }
    let date = rows
        .first()
        .and_then(|r| r["time"].as_str())
        .map(|t| t.chars().take(10).collect::<String>().replace('-', ""))
        .unwrap_or_default();
    Ok(json!({"date": date, "rows": rows}))
}

// ---------------------------------------------------------------- 入库/查询
async fn save_sector_flow(
    state: &AppState,
    d: &str,
    rows: &[RowMap],
    source: &str,
) -> AppResult<usize> {
    if rows.is_empty() {
        return Ok(0);
    }
    let table = if source == "cls" {
        "sector_fund_flow_cls"
    } else {
        "sector_fund_flow"
    };
    // 对齐源 `store.save_sector_flow(d, rows)`：`date = d or r.get("date")`，
    // 且只写表内固定列（导入的外部行可能带额外字段）
    const FLOW_COLS: [&str; 14] = [
        "date",
        "biz",
        "code",
        "name",
        "index_price",
        "pct",
        "main_net",
        "main_ratio",
        "super_net",
        "big_net",
        "mid_net",
        "small_net",
        "net_5d",
        "net_10d",
    ];
    let prepared: Vec<RowMap> = rows
        .iter()
        .map(|r| {
            let mut m = RowMap::new();
            for k in FLOW_COLS {
                let v = if k == "date" && !d.is_empty() {
                    Value::from(d)
                } else {
                    r.get(k).cloned().unwrap_or(Value::Null)
                };
                m.insert(k.to_string(), v);
            }
            m
        })
        .collect();
    db::upsert_many(&state.db, table, &prepared, &["date", "biz", "code"]).await?;
    Ok(prepared.len())
}

fn flow_table(source: &str) -> &'static str {
    if source == "cls" {
        "sector_fund_flow_cls"
    } else {
        "sector_fund_flow"
    }
}

async fn sector_flow_exists(state: &AppState, d: &str, source: &str) -> AppResult<bool> {
    Ok(db::count(
        &state.db,
        &format!("SELECT COUNT(*) FROM {} WHERE date = ?", flow_table(source)),
        &[DbVal::text(d)],
    )
    .await?
        > 0)
}

async fn sector_flow_dates(state: &AppState, source: &str) -> AppResult<Vec<String>> {
    let rows = db::fetch_all(
        &state.db,
        &format!(
            "SELECT DISTINCT date FROM {} ORDER BY date",
            flow_table(source)
        ),
        &[],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

pub async fn get_sector_flow(
    state: &AppState,
    d: &str,
    biz: &str,
    source: &str,
) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        &format!(
            "SELECT * FROM {} WHERE date = ? AND biz = ?",
            flow_table(source)
        ),
        &[DbVal::text(d), DbVal::text(biz)],
    )
    .await
}

async fn get_sector_flow_window(
    state: &AppState,
    biz: &str,
    start: &str,
    end: &str,
) -> AppResult<Vec<RowMap>> {
    // 对齐源 `store.get_sector_flow_window`：只取 code,date,main_net 并按 code,date 排序
    // （`board_rank` 依赖 `latest` 仅含这三列，`latest.get("net_{win}d")` 恒为 None）
    db::fetch_all(
        &state.db,
        "SELECT code, date, main_net FROM sector_fund_flow WHERE biz = ? AND date BETWEEN ? AND ? \
         ORDER BY code, date",
        &[DbVal::text(biz), DbVal::text(start), DbVal::text(end)],
    )
    .await
}

async fn get_sector_codes(
    state: &AppState,
    biz: &str,
    d: &str,
    source: &str,
) -> AppResult<HashMap<String, String>> {
    let rows = db::fetch_all(
        &state.db,
        &format!(
            "SELECT code, name FROM {} WHERE biz = ? AND date = ?",
            flow_table(source)
        ),
        &[DbVal::text(biz), DbVal::text(d)],
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let c = r.get("code").and_then(Value::as_str)?.to_string();
            let n = r
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Some((c, n))
        })
        .collect())
}

async fn get_sector_history(
    state: &AppState,
    biz: &str,
    code: &str,
    days: i64,
    source: &str,
) -> AppResult<Vec<RowMap>> {
    let mut rows = db::fetch_all(
        &state.db,
        &format!(
            "SELECT * FROM {} WHERE biz = ? AND code = ? ORDER BY date DESC LIMIT ?",
            flow_table(source)
        ),
        &[DbVal::text(biz), DbVal::text(code), DbVal::Int(days)],
    )
    .await?;
    rows.reverse();
    Ok(rows)
}

async fn sector_dates(state: &AppState) -> AppResult<Vec<String>> {
    let v = state
        .cache
        .local_json("api:ff/sector_dates", 30, || async {
            let mut set = std::collections::BTreeSet::new();
            set.extend(sector_flow_dates(state, "em").await?);
            set.extend(sector_flow_dates(state, "cls").await?);
            Ok(serde_json::json!(set.into_iter().collect::<Vec<String>>()))
        })
        .await?;
    serde_json::from_value(v).map_err(|e| AppError::Other(e.to_string()))
}

// ---------------------------------------------------------------- 抓取入库
pub async fn ensure_sector_flow(state: &AppState, date_: &str) -> AppResult<Value> {
    let d = date_.to_string();
    let want = latest_trading_date();
    if d != want {
        return Ok(
            json!({"date": d, "status": "mismatch", "want": want, "count": 0, "industry": 0, "concept": 0}),
        );
    }
    if sector_flow_exists(state, &d, "em").await? {
        return Ok(json!({"date": d, "status": "cached", "count": 0}));
    }
    if sector_flow_exists(state, &d, "cls").await? {
        return Ok(json!({"date": d, "source": "cls", "status": "cached", "count": 0}));
    }
    let mut rows: Vec<RowMap> = Vec::new();
    if breaker_allow(state) {
        let budget = Duration::from_secs_f64(state.config.ff_fetch_budget * 0.6);
        match tokio::time::timeout(budget, fetch_sector_snapshot(state)).await {
            Ok(r) if !r.is_empty() => {
                rows = r;
                breaker_success();
            }
            Ok(_) => {
                breaker_failure(state);
                tracing::warn!("东财板块资金返回空(风控/拒连)，切换财联社");
            }
            Err(_) => {
                breaker_failure(state);
                tracing::warn!("东财板块资金超时，切换财联社");
            }
        }
    } else {
        tracing::info!("资金流东财源熔断中，跳过直连抓取");
    }
    if !rows.is_empty() {
        let n = save_sector_flow(state, &d, &rows, "em").await?;
        db::set_fetch_meta(&state.db, &d, "sector_flow").await?;
        let industry = rows
            .iter()
            .filter(|r| r.get("biz").and_then(Value::as_str) == Some("industry"))
            .count();
        let concept = rows
            .iter()
            .filter(|r| r.get("biz").and_then(Value::as_str) == Some("concept"))
            .count();
        return Ok(
            json!({"date": d, "source": "em", "status": "ok", "count": n, "industry": industry, "concept": concept}),
        );
    }
    let budget = Duration::from_secs_f64(state.config.ff_fetch_budget * 0.25);
    let rows = match tokio::time::timeout(budget, fetch_sector_snapshot_cls(state)).await {
        Ok(r) => r,
        Err(_) => {
            tracing::warn!("财联社板块资金超时");
            Vec::new()
        }
    };
    if rows.is_empty() {
        return Ok(json!({
            "date": d, "status": "empty", "count": 0,
            "reason": if !breaker_allow(state) { "breaker_open" } else { "unavailable" },
            "breaker": breaker_status(),
            "inflight": 0,
        }));
    }
    let n = save_sector_flow(state, &d, &rows, "cls").await?;
    db::set_fetch_meta(&state.db, &d, "sector_flow").await?;
    let industry = rows
        .iter()
        .filter(|r| r.get("biz").and_then(Value::as_str) == Some("industry"))
        .count();
    let concept = rows
        .iter()
        .filter(|r| r.get("biz").and_then(Value::as_str) == Some("concept"))
        .count();
    Ok(
        json!({"date": d, "source": "cls", "status": "ok", "count": n, "industry": industry, "concept": concept}),
    )
}

// ---------------------------------------------------------------- 排行
type RollupEntry = (f64, i64, RowMap);
type RollupResult = (Vec<String>, HashMap<String, RollupEntry>);

fn rollup_by_code(rows: &[RowMap]) -> RollupResult {
    // 保留首次出现顺序：Python 的 dict 插入序来自 SQL 行序，同值并列时按该序稳定排列
    let mut order: Vec<String> = Vec::new();
    let mut agg: HashMap<String, RollupEntry> = HashMap::new();
    for r in rows {
        let code = r
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !agg.contains_key(&code) {
            order.push(code.clone());
        }
        let e = agg.entry(code).or_insert_with(|| (0.0, 0, r.clone()));
        if let Some(v) = r.get("main_net").and_then(Value::as_f64) {
            e.0 += v;
            e.1 += 1;
        }
        let cur = r.get("date").and_then(Value::as_str).unwrap_or("");
        let latest = e.2.get("date").and_then(Value::as_str).unwrap_or("");
        if cur > latest {
            e.2 = r.clone();
        }
    }
    (order, agg)
}

async fn board_rank(state: &AppState, date_: &str, biz: &str, win: i64) -> AppResult<Vec<Value>> {
    let em_dates = sector_flow_dates(state, "em").await?;
    if !em_dates.contains(&date_.to_string()) {
        let cls_dates = sector_flow_dates(state, "cls").await?;
        if cls_dates.contains(&date_.to_string()) {
            let mut rows = get_sector_flow(state, date_, biz, "cls").await?;
            rows.sort_by(|a, b| {
                let x = b.get("main_net").and_then(Value::as_f64).unwrap_or(0.0);
                let y = a.get("main_net").and_then(Value::as_f64).unwrap_or(0.0);
                x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
            });
            return Ok(rows
                .into_iter()
                .map(|r| {
                    json!({
                        "code": r.get("code").cloned().unwrap_or(Value::Null),
                        "name": r.get("name").cloned().unwrap_or(Value::Null),
                        "pct": r.get("pct").cloned().unwrap_or(Value::Null),
                        "main_ratio": r.get("main_ratio").cloned().unwrap_or(Value::Null),
                        "super_net": r.get("super_net").cloned().unwrap_or(Value::Null),
                        "big_net": r.get("big_net").cloned().unwrap_or(Value::Null),
                        "mid_net": r.get("mid_net").cloned().unwrap_or(Value::Null),
                        "small_net": r.get("small_net").cloned().unwrap_or(Value::Null),
                        "net_5d": r.get("net_5d").cloned().unwrap_or(Value::Null),
                        "net_10d": r.get("net_10d").cloned().unwrap_or(Value::Null),
                        "net_sum": r.get("main_net").cloned().unwrap_or(Value::Null),
                        "days": 1,
                        "src": "cls",
                    })
                })
                .collect());
        }
        return Ok(Vec::new());
    }
    let idx = em_dates.iter().position(|x| x == date_).unwrap_or(0);
    let start = em_dates[idx.saturating_sub((win - 1).max(0) as usize)].clone();
    let rows = get_sector_flow_window(state, biz, &start, date_).await?;
    let names = get_sector_codes(state, biz, date_, "em").await?;
    let today = get_sector_flow(state, date_, biz, "em").await?;
    let today_by_code: HashMap<String, RowMap> = today
        .into_iter()
        .filter_map(|r| {
            r.get("code")
                .and_then(Value::as_str)
                .map(|c| (c.to_string(), r.clone()))
        })
        .collect();
    let (order, agg) = rollup_by_code(&rows);
    let mut out: Vec<Value> = Vec::new();
    for code in order {
        let (sum, have, latest) = agg[&code].clone();
        let detail = today_by_code.get(&code).cloned().unwrap_or_default();
        let mut src = "local";
        let net = if have >= win {
            Some(sum)
        } else if win == 1 {
            latest.get("main_net").and_then(Value::as_f64)
        } else {
            match latest.get(&format!("net_{win}d")).and_then(Value::as_f64) {
                Some(v) => {
                    src = "em";
                    Some(v)
                }
                None => Some(sum),
            }
        };
        let pick = |a: &str, b: &str| -> Value {
            detail
                .get(a)
                .filter(|v| !v.is_null())
                .cloned()
                .or_else(|| latest.get(b).cloned())
                .unwrap_or(Value::Null)
        };
        let name = detail
            .get("name")
            .and_then(Value::as_str)
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .or_else(|| {
                latest
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .or_else(|| names.get(&code).cloned())
            .unwrap_or_else(|| code.clone());
        out.push(json!({
            "code": code,
            "name": name,
            "pct": pick("pct", "pct"),
            "main_ratio": detail.get("main_ratio").cloned().unwrap_or(Value::Null),
            "super_net": detail.get("super_net").cloned().unwrap_or(Value::Null),
            "big_net": detail.get("big_net").cloned().unwrap_or(Value::Null),
            "mid_net": detail.get("mid_net").cloned().unwrap_or(Value::Null),
            "small_net": detail.get("small_net").cloned().unwrap_or(Value::Null),
            "net_5d": detail.get("net_5d").cloned().unwrap_or(Value::Null),
            "net_10d": detail.get("net_10d").cloned().unwrap_or(Value::Null),
            "net_sum": net,
            "days": have,
            "src": src,
        }));
    }
    out.sort_by(|a, b| {
        let x = b.get("net_sum").and_then(Value::as_f64).unwrap_or(0.0);
        let y = a.get("net_sum").and_then(Value::as_f64).unwrap_or(0.0);
        x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(out)
}

async fn import_flow_rows(state: &AppState, rows: &[Value]) -> AppResult<Value> {
    let mut cleaned: Vec<RowMap> = Vec::new();
    for r in rows {
        let Some(o) = r.as_object() else { continue };
        let date = o.get("date").map(fmt_date).unwrap_or_default();
        if date.is_empty()
            || o.get("code")
                .and_then(Value::as_str)
                .map(str::is_empty)
                .unwrap_or(true)
            || o.get("biz")
                .and_then(Value::as_str)
                .map(str::is_empty)
                .unwrap_or(true)
        {
            continue;
        }
        let mut m = o.clone();
        m.insert("date".into(), Value::from(date));
        cleaned.push(m);
    }
    let n = save_sector_flow(state, "", &cleaned, "em").await?;
    Ok(json!({"ok": true, "imported": n, "dropped": rows.len() - cleaned.len()}))
}

async fn board_history(state: &AppState, code: &str, biz: &str, days: i64) -> AppResult<Value> {
    let mut rows = get_sector_history(state, biz, code, days, "em").await?;
    if rows.is_empty() && code.starts_with("cls") {
        rows = get_sector_history(state, biz, code, days, "cls").await?;
    }
    let dates = sector_flow_dates(state, "em").await?;
    let cls_dates = sector_flow_dates(state, "cls").await?;
    let mut name = code.to_string();
    if let Some(last) = dates.last() {
        if let Some(n) = get_sector_codes(state, biz, last, "em").await?.get(code) {
            name = n.clone();
        }
    }
    if name == code {
        if let Some(last) = cls_dates.last() {
            if let Some(n) = get_sector_codes(state, biz, last, "cls").await?.get(code) {
                name = n.clone();
            }
        }
    }
    let out: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "date": r.get("date").cloned().unwrap_or(Value::Null),
                "pct": r.get("pct").cloned().unwrap_or(Value::Null),
                "main_net": r.get("main_net").cloned().unwrap_or(Value::Null),
                "main_ratio": r.get("main_ratio").cloned().unwrap_or(Value::Null),
                "super_net": r.get("super_net").cloned().unwrap_or(Value::Null),
                "big_net": r.get("big_net").cloned().unwrap_or(Value::Null),
                "net_5d": r.get("net_5d").cloned().unwrap_or(Value::Null),
                "net_10d": r.get("net_10d").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    Ok(json!({"code": code, "name": name, "rows": out}))
}

// ---------------------------------------------------------------- 行情补全 / 行业
async fn quotes_em(state: &AppState, codes: &[String]) -> HashMap<String, Map<String, Value>> {
    let mut out = HashMap::new();
    if codes.is_empty() || !src_ok("em_ulist") {
        return out;
    }
    let secids: Vec<String> = codes.iter().map(|c| secid(c)).collect();
    let params = vec![
        ("fltt".to_string(), "2".to_string()),
        ("invt".to_string(), "2".to_string()),
        (
            "fields".to_string(),
            "f2,f3,f6,f8,f12,f14,f100,f20,f21".to_string(),
        ),
        ("secids".to_string(), secids.join(",")),
    ];
    for base in [ULIST, ULIST_PUSH2] {
        let Ok(v) = get_json(state, base, &params, "https://data.eastmoney.com/", 1).await else {
            continue;
        };
        for row in v
            .get("data")
            .and_then(|d| d.get("diff"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let code = row
                .get("f12")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if code.is_empty() {
                continue;
            }
            out.insert(
                code,
                Map::from_iter([
                    (
                        "name".to_string(),
                        row.get("f14").cloned().unwrap_or(Value::Null),
                    ),
                    ("price".to_string(), opt(fl(row.get("f2"), 1.0))),
                    ("pct".to_string(), opt(fl(row.get("f3"), 1.0))),
                    ("amount".to_string(), opt(fl(row.get("f6"), 1.0))),
                    ("turnover".to_string(), opt(fl(row.get("f8"), 1.0))),
                    ("total_mv".to_string(), opt(fl(row.get("f20"), 1.0))),
                    ("float_mv".to_string(), opt(fl(row.get("f21"), 1.0))),
                    (
                        "industry".to_string(),
                        row.get("f100").cloned().unwrap_or(Value::from("")),
                    ),
                ]),
            );
        }
        if !out.is_empty() {
            src_up("em_ulist");
            return out;
        }
    }
    src_fail("em_ulist");
    out
}

fn secid(code: &str) -> String {
    let c = code;
    if c.starts_with("60")
        || c.starts_with("68")
        || c.starts_with("50")
        || c.starts_with("51")
        || c.starts_with("56")
        || c.starts_with('9')
    {
        format!("1.{c}")
    } else {
        format!("0.{c}")
    }
}

async fn quotes_full(state: &AppState, codes: &[String]) -> HashMap<String, Map<String, Value>> {
    let mut out: HashMap<String, Map<String, Value>> = HashMap::new();
    if codes.is_empty() {
        return out;
    }
    for (code, q) in crate::modules::watch::quotes::fetch_quotes_full(&state.http, codes).await {
        if let Value::Object(m) = q {
            out.insert(code, m);
        }
    }
    let missing = |out: &HashMap<String, Map<String, Value>>, keys: &[&str]| -> Vec<String> {
        codes
            .iter()
            .filter(|c| match out.get(*c) {
                None => true,
                Some(q) => keys
                    .iter()
                    .any(|k| q.get(*k).map(Value::is_null).unwrap_or(true)),
            })
            .cloned()
            .collect()
    };
    let miss = missing(&out, &["pct", "amount"]);
    if !miss.is_empty() {
        for (c, q) in quotes_em(state, &miss).await {
            let cur = out.entry(c).or_default();
            for (k, v) in q {
                if cur.get(&k).map(Value::is_null).unwrap_or(true)
                    && !v.is_null()
                    && v.as_str() != Some("")
                {
                    cur.insert(k, v);
                }
            }
        }
    }
    let miss = missing(&out, &["amount"]);
    if !miss.is_empty() {
        if let Ok(snap) = store::latest_snapshot_by_codes(&state.db, &miss).await {
            for c in miss {
                let Some(s) = snap.get(&c) else { continue };
                let cur = out.entry(c).or_default();
                for k in [
                    "name", "price", "pct", "amount", "turnover", "total_mv", "float_mv",
                ] {
                    if cur.get(k).map(Value::is_null).unwrap_or(true) {
                        if let Some(v) = s.get(k) {
                            if !v.is_null() {
                                cur.insert(k.to_string(), v.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

async fn industry_of(state: &AppState, codes: &[String]) -> HashMap<String, String> {
    let stored = crate::modules::auction::store::get_stock_industry(state, codes)
        .await
        .unwrap_or_default();
    let mut out = stored.clone();
    let todo: Vec<String> = codes
        .iter()
        .filter(|c| !out.contains_key(*c))
        .cloned()
        .collect();
    if !todo.is_empty() {
        let mut fresh: HashMap<String, String> = HashMap::new();
        for (c, q) in quotes_em(state, &todo).await {
            if let Some(ind) = q
                .get("industry")
                .and_then(Value::as_str)
                .filter(|x| !x.is_empty())
            {
                fresh.insert(c, ind.to_string());
            }
        }
        if !fresh.is_empty() {
            let _ = save_stock_industry(state, &fresh).await;
            out.extend(fresh);
        }
    }
    out
}

async fn save_stock_industry(state: &AppState, mapping: &HashMap<String, String>) -> AppResult<()> {
    let rows: Vec<RowMap> = mapping
        .iter()
        .filter(|(c, _)| !c.is_empty() && !crate::codes::is_bj_code(c))
        .map(|(c, ind)| {
            Map::from_iter([
                ("code".to_string(), Value::from(c.clone())),
                ("industry".to_string(), Value::from(ind.clone())),
                (
                    "updated_at".to_string(),
                    Value::from(crate::time::now_str()),
                ),
            ])
        })
        .collect();
    db::upsert_many(&state.db, "stock_industry", &rows, &["code"]).await?;
    Ok(())
}

async fn fill_industry(state: &AppState, rows: &mut [RowMap], overwrite: bool) {
    let miss: Vec<String> = rows
        .iter()
        .filter(|r| {
            let code = r.get("code").and_then(Value::as_str).unwrap_or("");
            if code.is_empty() {
                return false;
            }
            if overwrite {
                return true;
            }
            matches!(
                r.get("industry").and_then(Value::as_str),
                None | Some("") | Some("-")
            )
        })
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    if miss.is_empty() {
        return;
    }
    let known = industry_of(state, &miss).await;
    for r in rows.iter_mut() {
        let code = r
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(hit) = known.get(&code) {
            let empty = matches!(
                r.get("industry").and_then(Value::as_str),
                None | Some("") | Some("-")
            );
            if overwrite || empty {
                r.insert("industry".into(), Value::from(hit.clone()));
            }
        }
    }
}

// ---------------------------------------------------------------- 创业板权重
async fn fetch_cyb_weights(state: &AppState) -> (Vec<RowMap>, &'static str) {
    let params = vec![("indexcode".to_string(), CYB_INDEX.to_string())];
    let v = match get_json(state, CNI_SAMPLE, &params, "https://www.cnindex.com.cn/", 2).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("获取创业板成分权重失败：{e}");
            return (Vec::new(), "中证指数网");
        }
    };
    let rows = v
        .get("data")
        .and_then(|d| d.get("rows"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<RowMap> = Vec::new();
    for row in rows {
        let code = format!(
            "{:0>6}",
            row.get("seccode")
                .map(|v| v.as_str().unwrap_or("").trim().to_string())
                .unwrap_or_default()
        );
        if code.len() != 6 || code.trim_matches('0').is_empty() {
            continue;
        }
        let w = row.get("weight");
        let wv = match w {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(s)) if !s.is_empty() => s.parse::<f64>().ok(),
            _ => None,
        };
        let weight_str = match wv {
            Some(x) => format!("{x:.2}%"),
            None => match w {
                Some(Value::String(s)) if !s.is_empty() => format!("{s}%"),
                Some(Value::Number(n)) => format!("{n}%"),
                _ => "-".to_string(),
            },
        };
        out.push(Map::from_iter([
            ("code".to_string(), Value::from(code)),
            (
                "name".to_string(),
                Value::from(row.get("secname").and_then(Value::as_str).unwrap_or("")),
            ),
            (
                "industry".to_string(),
                Value::from(row.get("trade").and_then(Value::as_str).unwrap_or("")),
            ),
            ("weight".to_string(), opt(wv)),
            ("weight_str".to_string(), Value::from(weight_str)),
            (
                "date".to_string(),
                Value::from(row.get("dateStr").and_then(Value::as_str).unwrap_or("")),
            ),
        ]));
    }
    out.sort_by(|a, b| {
        let x = b.get("weight").and_then(Value::as_f64).unwrap_or(0.0);
        let y = a.get("weight").and_then(Value::as_f64).unwrap_or(0.0);
        x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
    });
    (out, "中证指数网")
}

async fn fetch_cyb_weight_top(state: &AppState, limit: i64) -> AppResult<Value> {
    let (weights, src) = fetch_cyb_weights(state).await;
    let codes: Vec<String> = weights
        .iter()
        .take(limit.max(0) as usize)
        .filter_map(|w| w.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    let quotes = quotes_full(state, &codes).await;
    let asof_date = weights
        .first()
        .and_then(|w| w.get("date"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut rows: Vec<RowMap> = Vec::new();
    for w in weights.iter().take(limit.max(0) as usize) {
        let c = w
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let q = quotes.get(&c).cloned().unwrap_or_default();
        let amt = q.get("amount").and_then(Value::as_f64);
        let name = w
            .get("name")
            .and_then(Value::as_str)
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .or_else(|| q.get("name").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| c.clone());
        rows.push(Map::from_iter([
            ("rank".to_string(), json!(rows.len() + 1)),
            ("code".to_string(), Value::from(c.clone())),
            ("name".to_string(), Value::from(name)),
            (
                "industry".to_string(),
                w.get("industry").cloned().unwrap_or(Value::from("")),
            ),
            (
                "weight".to_string(),
                w.get("weight").cloned().unwrap_or(Value::Null),
            ),
            (
                "weight_str".to_string(),
                w.get("weight_str").cloned().unwrap_or(Value::Null),
            ),
            ("asof".to_string(), Value::from(asof_date.clone())),
            (
                "price".to_string(),
                q.get("price").cloned().unwrap_or(Value::Null),
            ),
            (
                "pct".to_string(),
                q.get("pct").cloned().unwrap_or(Value::Null),
            ),
            (
                "amount".to_string(),
                amt.map(Value::from).unwrap_or(Value::Null),
            ),
            (
                "amount_yi".to_string(),
                amt.map(|x| json!(round_to(x / 1e8, 2)))
                    .unwrap_or(Value::Null),
            ),
            (
                "total_mv".to_string(),
                q.get("total_mv").cloned().unwrap_or(Value::Null),
            ),
            (
                "float_mv".to_string(),
                q.get("float_mv").cloned().unwrap_or(Value::Null),
            ),
        ]));
    }
    fill_industry(state, &mut rows, true).await;
    let wd = asof_date.replace('-', "");
    let wd = if wd.len() >= 8 {
        wd[..8].to_string()
    } else {
        wd
    };
    if !rows.is_empty() && wd.len() == 8 {
        if let Err(e) = save_ff_cyb_weight(state, &wd, &rows).await {
            tracing::warn!("创业板权重落库失败：{e}");
        }
    }
    Ok(json!({"rows": rows, "asof": asof_date, "source": src}))
}

async fn save_ff_cyb_weight(state: &AppState, wd: &str, rows: &[RowMap]) -> AppResult<usize> {
    let now = crate::time::now_str();
    let prepared: Vec<RowMap> = rows
        .iter()
        .map(|r| {
            Map::from_iter([
                ("weight_date".to_string(), Value::from(wd)),
                (
                    "code".to_string(),
                    r.get("code").cloned().unwrap_or(Value::Null),
                ),
                (
                    "name".to_string(),
                    r.get("name").cloned().unwrap_or(Value::Null),
                ),
                (
                    "industry".to_string(),
                    r.get("industry").cloned().unwrap_or(Value::Null),
                ),
                (
                    "weight".to_string(),
                    r.get("weight").cloned().unwrap_or(Value::Null),
                ),
                (
                    "rank".to_string(),
                    r.get("rank").cloned().unwrap_or(Value::Null),
                ),
                ("updated_at".to_string(), Value::from(now.clone())),
            ])
        })
        .collect();
    db::upsert_many(
        &state.db,
        "ff_cyb_weight",
        &prepared,
        &["weight_date", "code"],
    )
    .await?;
    Ok(prepared.len())
}

// ---------------------------------------------------------------- 成交额榜
struct AmountRowIn<'a> {
    code: &'a str,
    name: Option<&'a str>,
    price: Option<f64>,
    pct: Option<f64>,
    amount: Option<f64>,
    total_mv: Option<f64>,
    float_mv: Option<f64>,
    turnover: Option<f64>,
    industry: &'a str,
}

fn amount_row(input: AmountRowIn<'_>) -> RowMap {
    let AmountRowIn {
        code,
        name,
        price,
        pct,
        amount,
        total_mv,
        float_mv,
        turnover,
        industry,
    } = input;
    Map::from_iter([
        ("rank".to_string(), json!(0)),
        ("code".to_string(), Value::from(code)),
        ("name".to_string(), Value::from(name.unwrap_or(""))),
        ("price".to_string(), opt(price)),
        ("pct".to_string(), opt(pct)),
        ("amount".to_string(), opt(amount)),
        (
            "amount_yi".to_string(),
            amount
                .map(|a| json!(round_to(a / 1e8, 2)))
                .unwrap_or(Value::Null),
        ),
        ("total_mv".to_string(), opt(total_mv)),
        ("float_mv".to_string(), opt(float_mv)),
        ("turnover".to_string(), opt(turnover)),
        ("industry".to_string(), Value::from(industry)),
        ("rank_delta".to_string(), Value::Null),
        ("is_new".to_string(), Value::Bool(false)),
    ])
}

async fn amount_top_em(state: &AppState, limit: i64) -> Vec<RowMap> {
    if !src_ok("em_clist") {
        return Vec::new();
    }
    let params = vec![
        ("pn".to_string(), "1".to_string()),
        ("pz".to_string(), (limit * 2).clamp(limit, 100).to_string()),
        ("po".to_string(), "1".to_string()),
        ("np".to_string(), "1".to_string()),
        ("fltt".to_string(), "2".to_string()),
        ("invt".to_string(), "2".to_string()),
        ("fid".to_string(), "f6".to_string()),
        ("ut".to_string(), UT.to_string()),
        (
            "fs".to_string(),
            "m:0+t:6,m:0+t:80,m:1+t:2,m:1+t:23".to_string(),
        ),
        (
            "fields".to_string(),
            "f2,f3,f6,f8,f12,f14,f20,f21,f100".to_string(),
        ),
    ];
    for base in [CLIST, CLIST_PUSH2] {
        let Ok(v) = get_json(state, base, &params, "https://data.eastmoney.com/", 1).await else {
            continue;
        };
        let mut rows: Vec<RowMap> = Vec::new();
        for x in v
            .get("data")
            .and_then(|d| d.get("diff"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let code = x
                .get("f12")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if code.is_empty()
                || code.starts_with('4')
                || code.starts_with('8')
                || code.starts_with("92")
            {
                continue;
            }
            rows.push(amount_row(AmountRowIn {
                code: &code,
                name: x.get("f14").and_then(Value::as_str),
                price: fl(x.get("f2"), 1.0),
                pct: fl(x.get("f3"), 1.0),
                amount: fl(x.get("f6"), 1.0),
                total_mv: fl(x.get("f20"), 1.0),
                float_mv: fl(x.get("f21"), 1.0),
                turnover: fl(x.get("f8"), 1.0),
                industry: x.get("f100").and_then(Value::as_str).unwrap_or(""),
            }));
            if rows.len() as i64 >= limit {
                break;
            }
        }
        if !rows.is_empty() {
            src_up("em_clist");
            return rows;
        }
    }
    src_fail("em_clist");
    Vec::new()
}

async fn amount_top_sina(state: &AppState, limit: i64) -> Vec<RowMap> {
    let params = vec![
        ("page".to_string(), "1".to_string()),
        ("num".to_string(), limit.to_string()),
        ("sort".to_string(), "amount".to_string()),
        ("asc".to_string(), "0".to_string()),
        ("node".to_string(), "hs_a".to_string()),
    ];
    let v = match get_json(state, SINA_RANK, &params, "https://finance.sina.com.cn/", 1).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("新浪成交额排行失败：{e}");
            return Vec::new();
        }
    };
    let arr = v.as_array().cloned().unwrap_or_default();
    let mut rows: Vec<RowMap> = Vec::new();
    for x in arr {
        let code = x
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if code.is_empty()
            || code.starts_with('4')
            || code.starts_with('8')
            || code.starts_with("92")
        {
            continue;
        }
        rows.push(amount_row(AmountRowIn {
            code: &code,
            name: x.get("name").and_then(Value::as_str),
            price: fl(x.get("trade"), 1.0),
            pct: fl(x.get("changepercent"), 1.0),
            amount: fl(x.get("amount"), 1.0),
            total_mv: fl(x.get("mktcap"), 1e4),
            float_mv: fl(x.get("nmc"), 1e4),
            turnover: fl(x.get("turnoverratio"), 1.0),
            industry: "",
        }));
    }
    rows.truncate(limit.max(0) as usize);
    rows
}

async fn amount_top_snapshot(state: &AppState, limit: i64) -> (Vec<RowMap>, Option<String>) {
    let dates = match store::get_snapshot_dates(&state.db).await {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("本地快照兜底失败：{e}");
            return (Vec::new(), None);
        }
    };
    let Some(d) = dates.last().cloned() else {
        return (Vec::new(), None);
    };
    let mut snap: Vec<RowMap> = store::get_snapshot(&state.db, &d)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.get("amount").and_then(Value::as_f64).is_some())
        .collect();
    snap.sort_by(|a, b| {
        let x = b.get("amount").and_then(Value::as_f64).unwrap_or(0.0);
        let y = a.get("amount").and_then(Value::as_f64).unwrap_or(0.0);
        x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
    });
    let rows = snap
        .iter()
        .take(limit.max(0) as usize)
        .map(|s| {
            amount_row(AmountRowIn {
                code: s.get("code").and_then(Value::as_str).unwrap_or(""),
                name: s.get("name").and_then(Value::as_str),
                price: s.get("price").and_then(Value::as_f64),
                pct: s.get("pct").and_then(Value::as_f64),
                amount: s.get("amount").and_then(Value::as_f64),
                total_mv: s.get("total_mv").and_then(Value::as_f64),
                float_mv: s.get("float_mv").and_then(Value::as_f64),
                turnover: s.get("turnover").and_then(Value::as_f64),
                industry: s.get("industry").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect();
    (rows, Some(d))
}

async fn persist_amount_top(
    state: &AppState,
    rows: &mut [RowMap],
    date_: Option<&str>,
    persist: bool,
) -> AppResult<(Option<String>, String)> {
    let (mut data_date, mut closed) = amount_top_data_date_async(state).await;
    if let Some(d) = date_ {
        if d != data_date {
            data_date = d.to_string();
            closed = false;
        }
    }
    let mut prev_date: Option<String> = None;
    let mut prev_map: HashMap<String, i64> = HashMap::new();
    match ff_prev_amount_top_date(state, &data_date).await {
        Ok(p) => {
            prev_date = p.clone();
            if let Some(pd) = p {
                for r in ff_amount_top_rows(state, &pd).await.unwrap_or_default() {
                    if let (Some(c), Some(k)) = (
                        r.get("code").and_then(Value::as_str),
                        r.get("rank").and_then(Value::as_i64),
                    ) {
                        prev_map.insert(c.to_string(), k);
                    }
                }
            }
            for r in rows.iter_mut() {
                let code = r
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match prev_map.get(&code) {
                    None => {
                        r.insert("is_new".into(), Value::Bool(!prev_map.is_empty()));
                        r.insert("rank_delta".into(), Value::Null);
                    }
                    Some(p) => {
                        let cur = r.get("rank").and_then(Value::as_i64).unwrap_or(0);
                        r.insert("rank_delta".into(), json!(p - cur));
                        r.insert("is_new".into(), Value::Bool(false));
                    }
                }
            }
            if persist && closed && !rows.is_empty() {
                save_ff_amount_top(state, &data_date, rows).await?;
            }
        }
        Err(e) => tracing::warn!("成交额榜落库/名次计算失败：{e}"),
    }
    Ok((prev_date, data_date))
}

async fn amount_top_data_date_async(state: &AppState) -> (String, bool) {
    use chrono::Timelike;
    let bj = crate::time::now_cn();
    let today = bj.format("%Y%m%d").to_string();
    let hm = bj.hour() * 100 + bj.minute();
    if hm >= 1520 {
        let trading = crate::store::is_trading_day(&state.db, &today)
            .await
            .ok()
            .flatten();
        if trading != Some(false) {
            return (today, true);
        }
    }
    let prev = crate::store::prev_trading_day(&state.db, &today)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(latest_trading_date);
    (prev, false)
}

async fn ff_prev_amount_top_date(state: &AppState, date_: &str) -> AppResult<Option<String>> {
    db::fetch_scalar_str(
        &state.db,
        "SELECT MAX(date) FROM ff_amount_top WHERE date < ?",
        &[DbVal::text(date_)],
    )
    .await
}

async fn ff_amount_top_rows(state: &AppState, date_: &str) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM ff_amount_top WHERE date = ? ORDER BY rank",
        &[DbVal::text(date_)],
    )
    .await
}

async fn save_ff_amount_top(state: &AppState, date_: &str, rows: &[RowMap]) -> AppResult<usize> {
    let now = crate::time::now_str();
    let prepared: Vec<RowMap> = rows
        .iter()
        .map(|r| {
            Map::from_iter([
                ("date".to_string(), Value::from(date_)),
                (
                    "code".to_string(),
                    r.get("code").cloned().unwrap_or(Value::Null),
                ),
                (
                    "name".to_string(),
                    r.get("name").cloned().unwrap_or(Value::Null),
                ),
                (
                    "rank".to_string(),
                    r.get("rank").cloned().unwrap_or(Value::Null),
                ),
                (
                    "price".to_string(),
                    r.get("price").cloned().unwrap_or(Value::Null),
                ),
                (
                    "pct".to_string(),
                    r.get("pct").cloned().unwrap_or(Value::Null),
                ),
                (
                    "amount".to_string(),
                    r.get("amount").cloned().unwrap_or(Value::Null),
                ),
                (
                    "total_mv".to_string(),
                    r.get("total_mv").cloned().unwrap_or(Value::Null),
                ),
                (
                    "industry".to_string(),
                    r.get("industry").cloned().unwrap_or(Value::Null),
                ),
                ("updated_at".to_string(), Value::from(now.clone())),
            ])
        })
        .collect();
    db::upsert_many(&state.db, "ff_amount_top", &prepared, &["date", "code"]).await?;
    Ok(prepared.len())
}

fn amount_top_ratio(
    state_quotes: &HashMap<String, Map<String, Value>>,
    rows: &[RowMap],
) -> (Option<f64>, Option<f64>) {
    // 对齐源 `_amount_top_ratio`：`q = fetch_quotes_full([...]); sum(v["amount"] for v in q.values())`
    // 腾讯 _tx_raw 以 `f[2]`（指数为不带前缀的 000001/399106）为 key，故这里不能按带前缀 key 查找
    let total: f64 = state_quotes
        .values()
        .filter_map(|q| q.get("amount").and_then(Value::as_f64))
        .sum();
    if total <= 0.0 || rows.is_empty() {
        return (None, None);
    }
    let top: f64 = rows
        .iter()
        .filter_map(|r| r.get("amount").and_then(Value::as_f64))
        .sum();
    (
        Some(round_to(top / total * 100.0, 2)),
        Some(round_to(total / 1e8, 2)),
    )
}

async fn fetch_market_amount_top(state: &AppState, limit: i64) -> AppResult<Value> {
    let mut rows = amount_top_em(state, limit).await;
    let mut source = "eastmoney";
    let mut date_: Option<String> = None;
    if rows.is_empty() {
        rows = amount_top_sina(state, limit).await;
        source = "sina";
    }
    if rows.is_empty() {
        let (r, d) = amount_top_snapshot(state, limit).await;
        rows = r;
        date_ = d;
        source = "snapshot";
    }
    if rows.is_empty() {
        return Ok(json!({
            "rows": [], "source": "none", "date": amount_top_data_date_async(state).await.0,
            "prev_date": null, "top_ratio": null, "total_amount_yi": null,
            "market_status": market_status(),
        }));
    }
    for (i, r) in rows.iter_mut().enumerate() {
        r.insert("rank".into(), json!(i + 1));
    }
    fill_industry(state, &mut rows, false).await;
    let (prev_date, data_date) =
        persist_amount_top(state, &mut rows, date_.as_deref(), source != "snapshot").await?;
    let index_codes: Vec<String> = ["sh000001", "sz399106"]
        .iter()
        .map(|x| x.to_string())
        .collect();
    let quotes = crate::modules::watch::quotes::fetch_quotes_full(&state.http, &index_codes).await;
    let quotes: HashMap<String, Map<String, Value>> = quotes
        .into_iter()
        .filter_map(|(k, v)| match v {
            Value::Object(m) => Some((k, m)),
            _ => None,
        })
        .collect();
    let (ratio, total_yi) = amount_top_ratio(&quotes, &rows);
    Ok(json!({
        "rows": rows, "top_ratio": ratio, "total_amount_yi": total_yi,
        "date": data_date, "prev_date": prev_date, "source": source,
        "market_status": market_status(),
    }))
}

// ---------------------------------------------------------------- 榜单历史
#[derive(Clone, Copy, PartialEq)]
enum Board {
    Amount,
    Cyb,
}

fn board_cfg(board: &str) -> Result<Board, AppError> {
    match board {
        "amount" => Ok(Board::Amount),
        "cyb" => Ok(Board::Cyb),
        _ => Err(AppError::bad_request("board 只支持 amount/cyb")),
    }
}

async fn rank_days_impl(state: &AppState, board: &str) -> AppResult<Vec<String>> {
    let rows = match board_cfg(board)? {
        Board::Amount => {
            db::fetch_all(
                &state.db,
                "SELECT DISTINCT date FROM ff_amount_top ORDER BY date",
                &[],
            )
            .await?
        }
        Board::Cyb => {
            db::fetch_all(
                &state.db,
                "SELECT DISTINCT weight_date AS date FROM ff_cyb_weight ORDER BY date",
                &[],
            )
            .await?
        }
    };
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

async fn rank_history_impl(
    state: &AppState,
    board: &str,
    code: &str,
    date: &str,
    days: i64,
) -> AppResult<Value> {
    let cfg = board_cfg(board)?;
    let cols = match cfg {
        Board::Amount => "date, code, name, rank, price, pct, amount, total_mv, industry",
        Board::Cyb => "weight_date AS date, code, name, rank, weight, industry",
    };
    if !date.is_empty() {
        let table = match cfg {
            Board::Amount => "ff_amount_top",
            Board::Cyb => "ff_cyb_weight",
        };
        let date_col = match cfg {
            Board::Amount => "date",
            Board::Cyb => "weight_date",
        };
        let mut rows = db::fetch_all(
            &state.db,
            &format!("SELECT {cols} FROM {table} WHERE {date_col} = ? ORDER BY rank"),
            &[DbVal::text(date)],
        )
        .await?;
        fill_industry(state, &mut rows, false).await;
        return Ok(json!({"board": board, "date": date, "rows": rows}));
    }
    if code.is_empty() {
        return Ok(json!({"board": board, "code": "", "rows": [], "error": "需要 code 或 date"}));
    }
    let (table, date_col) = match cfg {
        Board::Amount => ("ff_amount_top", "date"),
        Board::Cyb => ("ff_cyb_weight", "weight_date"),
    };
    let mut rows = db::fetch_all(
        &state.db,
        &format!("SELECT {cols} FROM {table} WHERE code = ? ORDER BY {date_col} DESC LIMIT ?"),
        &[DbVal::text(code), DbVal::Int(days)],
    )
    .await?;
    rows.reverse();
    Ok(json!({"board": board, "code": code, "rows": rows}))
}

pub async fn snapshot_rank_boards(state: &AppState) -> AppResult<Value> {
    let cyb = fetch_cyb_weight_top(state, 12).await?;
    let amt = fetch_market_amount_top(state, 20).await?;
    Ok(json!({
        "cyb": cyb.get("rows").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
        "amount": amt.get("rows").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
        "source": amt.get("source").cloned().unwrap_or(Value::Null),
        "date": amt.get("date").cloned().unwrap_or(Value::Null),
    }))
}

// ---------------------------------------------------------------- 路由
fn status_ttl(ttls: [(&str, u64); 3]) -> u64 {
    let status = market_status();
    ttls.iter()
        .find(|(k, _)| *k == status)
        .map(|(_, v)| *v)
        .unwrap_or(600)
}

#[allow(clippy::too_many_arguments)]
async fn cached_by_status<F, Fut>(
    state: &AppState,
    key_name: &str,
    ttls: [(&str, u64); 3],
    key_params: Value,
    label: &str,
    loader: F,
) -> AppResult<Json<Value>>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = AppResult<Value>>,
{
    let status = market_status();
    let key = crate::cache::AppCache::key("api", key_name, &key_params);
    if let Some(raw) = state.cache.get_string(&key).await {
        if let Ok(Value::Object(mut m)) = serde_json::from_str::<Value>(&raw) {
            m.insert("market_status".into(), json!(status));
            m.insert("cached".into(), json!(true));
            return Ok(success(Value::Object(m)));
        }
    }
    match loader().await {
        Ok(mut data) => {
            if let Value::Object(ref mut m) = data {
                m.insert("market_status".into(), json!(status));
            }
            state
                .cache
                .set_string(&key, &data.to_string(), status_ttl(ttls))
                .await;
            Ok(success(data))
        }
        Err(e) => {
            if let Some(raw) = state.cache.get_string(&key).await {
                if let Ok(Value::Object(mut stale)) = serde_json::from_str::<Value>(&raw) {
                    stale.insert(
                        "error".into(),
                        Value::from(format!("数据源暂不可用，已回退缓存：{}", e.message())),
                    );
                    stale.insert("market_status".into(), json!(status));
                    return Ok(success(Value::Object(stale)));
                }
            }
            Err(AppError::bad_gateway(format!(
                "{label}数据暂不可用：{}",
                e.message()
            )))
        }
    }
}

async fn realtime_flow(State(state): State<AppState>) -> AppResult<Json<Value>> {
    cached_by_status(
        &state,
        "realtime_flow",
        [("open", 5), ("lunch", 30), ("closed", 600)],
        json!({}),
        "东财资金流接口",
        || fetch_realtime_flow(&state),
    )
    .await
}

async fn dates(State(state): State<AppState>) -> AppResult<Json<Value>> {
    Ok(success(json!({"dates": sector_dates(&state).await?})))
}

#[derive(Debug, Deserialize)]
struct BoardQuery {
    #[serde(default)]
    date: String,
    #[serde(default = "industry_default")]
    biz: String,
    #[serde(default = "one")]
    win: String,
}
fn industry_default() -> String {
    "industry".into()
}
fn one() -> String {
    1.to_string()
}

async fn board(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<BoardQuery>,
) -> AppResult<Json<Value>> {
    if q.biz != "industry" && q.biz != "concept" {
        return Err(AppError::bad_request("biz must be industry|concept"));
    }
    let win = crate::extract::pydantic_int_range("win", &q.win, 1, 120)?;
    let dates = sector_dates(&state).await?;
    if dates.is_empty() {
        return Err(AppError::bad_request("暂无板块资金数据，请先抓取"));
    }
    let d = if q.date.is_empty() {
        dates[dates.len() - 1].clone()
    } else {
        q.date
    };
    let rows = board_rank(&state, &d, &q.biz, win).await?;
    Ok(success(
        json!({"date": d, "biz": q.biz, "win": win, "rows": rows}),
    ))
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default = "industry_default")]
    biz: String,
    #[serde(default = "days_120")]
    days: String,
}
fn days_120() -> String {
    120.to_string()
}

async fn history(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<HistoryQuery>,
) -> AppResult<Json<Value>> {
    if q.biz != "industry" && q.biz != "concept" {
        return Err(AppError::bad_request("biz must be industry|concept"));
    }
    let code = q
        .code
        .ok_or_else(|| AppError::unprocessable("code: Field required"))?;
    let days = crate::extract::pydantic_int_range("days", &q.days, 10, 250)?;
    let out = board_history(&state, &code, &q.biz, days).await?;
    Ok(success(out))
}

async fn fetch(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let d = latest_trading_date();
    let out = ensure_sector_flow(&state, &d).await?;
    Ok(success(out))
}

#[derive(Debug, Deserialize)]
struct ImportFlowRequest {
    #[serde(default)]
    rows: Vec<Value>,
    #[serde(default)]
    data: Option<Vec<Value>>,
}

async fn import_history(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<ImportFlowRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:write")?;
    let rows = if !body.rows.is_empty() {
        body.rows
    } else {
        body.data.unwrap_or_default()
    };
    if rows.is_empty() {
        return Err(AppError::bad_request("需要 rows 数组"));
    }
    if rows.len() > 1_500_000 {
        return Err(AppError::bad_request("数据行数超限"));
    }
    let out = import_flow_rows(&state, &rows).await?;
    Ok(success(out))
}

#[derive(Debug, Deserialize)]
struct CybQuery {
    #[serde(default = "ten")]
    limit: String,
    #[serde(default)]
    asof: String,
}
fn ten() -> String {
    10.to_string()
}

async fn cyb_weight_top(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<CybQuery>,
) -> AppResult<Json<Value>> {
    let limit = crate::extract::pydantic_int_range("limit", &q.limit, 1, 20)?;
    let asof = q.asof.clone();
    cached_by_status(
        &state,
        "ff_cyb_weight_top",
        [("open", 30), ("lunch", 60), ("closed", 300)],
        json!({"limit": limit, "asof": asof}),
        "创业板权重",
        || fetch_cyb_weight_top(&state, limit),
    )
    .await
}

#[derive(Debug, Deserialize)]
struct AmountTopQuery {
    #[serde(default = "twenty")]
    limit: String,
}
fn twenty() -> String {
    20.to_string()
}

async fn market_amount_top(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<AmountTopQuery>,
) -> AppResult<Json<Value>> {
    let limit = crate::extract::pydantic_int_range("limit", &q.limit, 1, 50)?;
    cached_by_status(
        &state,
        "ff_market_amount_top",
        [("open", 10), ("lunch", 30), ("closed", 300)],
        json!({"limit": limit}),
        "全市场成交额",
        || fetch_market_amount_top(&state, limit),
    )
    .await
}

#[derive(Debug, Deserialize)]
struct RankDaysQuery {
    #[serde(default = "amount_default")]
    board: String,
}
fn amount_default() -> String {
    "amount".into()
}

async fn rank_days_route(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<RankDaysQuery>,
) -> AppResult<Json<Value>> {
    let dates = rank_days_impl(&state, &q.board).await?;
    Ok(success(json!({"board": q.board, "dates": dates})))
}

#[derive(Debug, Deserialize)]
struct RankHistoryQuery {
    #[serde(default = "amount_default")]
    board: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    date: String,
    #[serde(default = "days_60")]
    days: String,
}
fn days_60() -> String {
    60.to_string()
}

async fn rank_history_route(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<RankHistoryQuery>,
) -> AppResult<Json<Value>> {
    let days = crate::extract::pydantic_int_range("days", &q.days, 1, 500)?;
    if !q.code.is_empty() && crate::codes::is_bj_code(&q.code) {
        return Err(AppError::bad_request(crate::codes::BJ_REJECT));
    }
    let out = rank_history_impl(&state, &q.board, &q.code, &q.date, days).await?;
    Ok(success(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_trading_date_is_weekday() {
        let d = latest_trading_date();
        assert_eq!(d.len(), 8);
        let date = chrono::NaiveDate::parse_from_str(&d, "%Y%m%d").unwrap();
        use chrono::Datelike;
        assert!(date.weekday().num_days_from_monday() < 5);
    }

    #[test]
    fn secid_market_prefixes() {
        assert_eq!(secid("600000"), "1.600000");
        assert_eq!(secid("000001"), "0.000001");
        assert_eq!(secid("300750"), "0.300750");
        assert_eq!(secid("900901"), "1.900901");
    }

    #[test]
    fn market_status_values() {
        assert!(["open", "lunch", "closed"].contains(&market_status()));
    }

    #[test]
    fn status_ttl_picks_by_status() {
        let ttls = [("open", 5u64), ("lunch", 30), ("closed", 600)];
        assert_eq!(
            status_ttl(ttls),
            ttls.iter().find(|(k, _)| *k == market_status()).unwrap().1
        );
    }
}
