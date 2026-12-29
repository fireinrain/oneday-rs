//! 同花顺公开数据源（Fuyao / Hithink Financial API）适配层。
//!
//! 原 Python 实现依赖闭源原生 `thsdk`（glibc `hq.so` + 临时账号）；Rust 侧改用
//! [`hithink_finance_rs`] 访问同花顺开放的 Fuyao REST API，使用 API Key 鉴权
//! （`HITHINK_FINANCE_API_KEY` / `[ths].api_key`）。对应能力：
//!
//! - 历史涨停/炸板/跌停池回补：`special_data_limit_up_pool` / `limit_break_pool` /
//!   `limit_down_pool` 按交易日分页遍历（原 SDK 按代码拉年度事件；公开 REST 仅按日提供）。
//! - 个股人气榜：`special_data_hot_stock_list`（24h 日榜，对应原 `rank_securities_by_popularity`）。
//! - 日 K 第三兜底源：`prices_historical`（`adjust=none` 原始价）。
//! - 盘口异动：公开 REST 无原 SDK `list_market_change_events` 的私有盘口流；这里用
//!   `special_data_anomaly_analysis_list`（个股异动解读）按原响应字段适配，保留
//!   `source/codes/type/title` 语义，详细差异记录在 `migration/modules/live.md` 与
//!   `migration/NEEDS_CONFIRMATION.md` Q-002。
//!
//! API Key 缺失时不启用该数据源：调用方返回原实现约定的 `unavailable` / 503 降级。

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::TimeZone;
use hithink_finance_rs::{AsyncClient, ClientOptions, Params};
use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct ThsSettings {
    pub api_key: String,
    pub base_url: String,
    pub timeout_sec: u64,
}

impl Default for ThsSettings {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            base_url: hithink_finance_rs::DEFAULT_BASE_URL.to_string(),
            timeout_sec: 20,
        }
    }
}

/// 构造 Fuyao 异步客户端；未配置 API Key 返回 `Ok(None)`（数据源静默不可用）。
pub fn build_client(settings: &ThsSettings) -> Result<Option<AsyncClient>, String> {
    let key = settings.api_key.trim();
    if key.is_empty() {
        return Ok(None);
    }
    let mut opts = ClientOptions::new(key.to_string());
    let base = settings.base_url.trim();
    if !base.is_empty() {
        opts = opts.with_base_url(base.trim_end_matches('/').to_string());
    }
    opts = opts.with_timeout(Duration::from_secs(settings.timeout_sec.clamp(1, 120)));
    opts = opts.with_max_concurrent(4);
    AsyncClient::new(opts)
        .map(Some)
        .map_err(|e| format!("同花顺 Fuyao 客户端初始化失败：{e}"))
}

fn err_text(e: hithink_finance_rs::Error) -> String {
    e.to_string()
}

fn as_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

fn as_i64(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|x| x as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn as_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn opt_f64(v: Option<&Value>) -> Value {
    as_f64(v).map(Value::from).unwrap_or(Value::Null)
}

/// 6 位 A 股代码 → thscode；北交所（4/8/92）与非沪深代码返回 None。
pub fn thscode(code: &str) -> Option<String> {
    let code = code.trim();
    if crate::codes::is_bj_code(code) || code.len() < 6 {
        return None;
    }
    let c6 = &code[..6];
    if !c6.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    match c6.as_bytes()[0] {
        b'6' | b'9' => Some(format!("{c6}.SH")),
        b'0' | b'3' => Some(format!("{c6}.SZ")),
        _ => None,
    }
}

fn ymd_to_ms_cn(d: chrono::NaiveDate) -> i64 {
    let naive = d.and_hms_opt(0, 0, 0).expect("valid midnight");
    crate::time::cn_tz()
        .from_local_datetime(&naive)
        .single()
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|| naive.and_utc().timestamp_millis())
}

fn ymd_to_ms_cn_str(d: &str) -> Option<i64> {
    crate::time::parse_ymd(d).map(ymd_to_ms_cn)
}

fn ms_to_cn_date(ms: i64) -> Option<String> {
    let dt = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)?;
    Some(
        dt.with_timezone(&crate::time::cn_tz())
            .format("%Y%m%d")
            .to_string(),
    )
}

fn ms_to_cn_datetime(ms: i64) -> Option<String> {
    let dt = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)?;
    Some(
        dt.with_timezone(&crate::time::cn_tz())
            .format("%Y-%m-%d %H:%M:%S")
            .to_string(),
    )
}

/// `HH:MM` / `HH:MM:SS` → 池表 `HHMMSS`（与东财 `zfill6` 一致）。
fn norm_hhmmss(raw: &str) -> Value {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    match digits.len() {
        0 => Value::Null,
        4 => Value::from(format!("{digits}00")),
        5 => Value::from(format!("{digits}0")),
        n if n >= 6 => Value::from(digits[..6].to_string()),
        _ => Value::Null,
    }
}

/// 日 K 第三兜底源（原始价，`adjust=none`）；北交所/不支持市场返回空。
pub async fn fetch_klines(
    client: &AsyncClient,
    code: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> Result<Vec<RowMap>, String> {
    let Some(ths_code) = thscode(code) else {
        return Ok(Vec::new());
    };
    if end < start {
        return Ok(Vec::new());
    }
    let start_ms = ymd_to_ms_cn(start);
    // 覆盖结束日全天（+1 天零点前 1ms）。
    let end_ms = ymd_to_ms_cn(end + chrono::Duration::days(1)) - 1;
    let params = Params::new()
        .with("thscode", ths_code)
        .with("interval", "1d")
        .with("start", start_ms.to_string())
        .with("end", end_ms.to_string())
        .with("adjust", "none");
    let resp = client
        .a_share
        .prices_historical(&params)
        .await
        .map_err(err_text)?;
    let arr = resp
        .data
        .get("item")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut rows: Vec<RowMap> = Vec::new();
    for item in arr {
        let Some(ms) = as_i64(item.get("date_ms")) else {
            continue;
        };
        let Some(date) = ms_to_cn_date(ms) else {
            continue;
        };
        let open = as_f64(item.get("open_price"));
        let high = as_f64(item.get("high_price"));
        let low = as_f64(item.get("low_price"));
        let close = as_f64(item.get("close_price"));
        if open.is_none() && high.is_none() && low.is_none() && close.is_none() {
            continue;
        }
        let volume = as_f64(item.get("volume"));
        // Fuyao `turnover` 为成交额（元）；池表/日线 `turnover` 语义为换手率，不混用。
        let amount = as_f64(item.get("turnover"));
        let mut m = RowMap::new();
        m.insert(
            "code".into(),
            Value::from(code.trim().chars().take(6).collect::<String>()),
        );
        m.insert("date".into(), Value::from(date));
        m.insert("open".into(), open.map(Value::from).unwrap_or(Value::Null));
        m.insert("high".into(), high.map(Value::from).unwrap_or(Value::Null));
        m.insert("low".into(), low.map(Value::from).unwrap_or(Value::Null));
        m.insert(
            "close".into(),
            close.map(Value::from).unwrap_or(Value::Null),
        );
        m.insert(
            "volume".into(),
            volume.map(Value::from).unwrap_or(Value::Null),
        );
        m.insert(
            "amount".into(),
            amount.map(Value::from).unwrap_or(Value::Null),
        );
        m.insert("turnover".into(), Value::Null);
        rows.push(m);
    }
    rows.sort_by(|a, b| {
        let da = a.get("date").and_then(Value::as_str).unwrap_or("");
        let db = b.get("date").and_then(Value::as_str).unwrap_or("");
        da.cmp(db)
    });
    Ok(rows)
}

/// 同花顺个股人气榜 TOP limit（Fuyao 公开接口单次最多 100 条）。
pub async fn popularity_rank(client: &AsyncClient, limit: i64) -> Result<Option<Value>, String> {
    let cap = limit.clamp(1, 200);
    let req_limit = cap.min(100);
    let params = Params::new()
        .with("period", "day")
        .with("limit", req_limit.to_string());
    let resp = client
        .a_share
        .special_data_hot_stock_list(&params)
        .await
        .map_err(err_text)?;
    let items = resp
        .data
        .get("item")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<Value> = Vec::new();
    for it in items {
        if out.len() as i64 >= cap {
            break;
        }
        let mut code = as_str(it.get("ticker"));
        if code.is_empty() {
            code = as_str(it.get("thscode"))
                .split('.')
                .next()
                .unwrap_or("")
                .to_string();
        }
        if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if crate::codes::is_bj_code(&code) {
            continue;
        }
        let name = {
            let n = as_str(it.get("name"));
            if n.is_empty() {
                code.clone()
            } else {
                n
            }
        };
        out.push(json!({
            "rank": as_i64(it.get("rank")).unwrap_or(0),
            "rank_change": as_i64(it.get("rank_change")).unwrap_or(0),
            "code": code,
            "name": name,
        }));
    }
    if out.is_empty() {
        return Ok(None);
    }
    let total = out.len();
    Ok(Some(json!({
        "source": "ths",
        "total": total,
        "items": out,
    })))
}

/// 同花顺异动解读（Fuyao 公开 REST 无原私有盘口异动流，使用
/// `special_data_anomaly_analysis_list` 适配为原 `/api/live/ths/changes` 字段）。
pub async fn market_change_events(
    client: &AsyncClient,
    limit: i64,
) -> Result<Option<Value>, String> {
    let cap = limit.clamp(1, 200) as usize;
    let params = Params::new();
    let resp = client
        .a_share
        .special_data_anomaly_analysis_list(&params)
        .await
        .map_err(err_text)?;
    let data = resp.data;
    let timestamp_ms = as_i64(data.get("timestamp"));
    let published_at = timestamp_ms.and_then(ms_to_cn_datetime).unwrap_or_default();
    let time = if published_at.len() >= 16 {
        published_at[11..16].to_string()
    } else {
        published_at.clone()
    };
    let arr = data
        .get("item")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut items: Vec<Value> = Vec::new();
    for it in arr {
        if items.len() >= cap {
            break;
        }
        let code = as_str(it.get("thscode"))
            .split('.')
            .next()
            .unwrap_or("")
            .to_string();
        if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if crate::codes::is_bj_code(&code) {
            continue;
        }
        let name = as_str(it.get("stock_name"));
        let tag = as_str(it.get("tag_name"));
        let content = as_str(it.get("analysis_content"));
        let keywords: Vec<String> = it
            .get("keyword_list")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let codes = vec![json!({"code": code, "name": name})];
        items.push(json!({
            "time": time,
            "published_at": published_at,
            "title": content,
            "main_title": tag,
            "type": tag,
            "codes": codes,
            "news_title": keywords.join("、"),
        }));
    }
    if items.is_empty() {
        return Ok(None);
    }
    let total = items.len();
    Ok(Some(
        json!({"source": "ths", "total": total, "items": items}),
    ))
}

#[derive(Clone, Copy)]
enum PoolKind {
    Up,
    Break,
    Down,
}

async fn fetch_pool_page(
    client: &AsyncClient,
    kind: PoolKind,
    date_ms: i64,
    page: i64,
    size: i64,
) -> Result<Value, String> {
    let params = Params::new()
        .with("date_ms", date_ms.to_string())
        .with("page", page.to_string())
        .with("size", size.to_string());
    let resp = match kind {
        PoolKind::Up => client.a_share.special_data_limit_up_pool(&params).await,
        PoolKind::Break => client.a_share.special_data_limit_break_pool(&params).await,
        PoolKind::Down => client.a_share.special_data_limit_down_pool(&params).await,
    }
    .map_err(err_text)?;
    Ok(resp.data)
}

fn map_pool_item(kind: PoolKind, d: &str, item: &Value) -> Option<RowMap> {
    let mut code = as_str(item.get("ticker"));
    if code.is_empty() {
        code = as_str(item.get("thscode"))
            .split('.')
            .next()
            .unwrap_or("")
            .to_string();
    }
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if crate::codes::is_bj_code(&code) {
        return None;
    }
    let name = as_str(item.get("name"));
    let mut m = RowMap::new();
    m.insert("date".into(), Value::from(d));
    m.insert("code".into(), Value::from(code));
    m.insert("name".into(), Value::from(name));
    match kind {
        PoolKind::Up => {
            m.insert("pct".into(), opt_f64(item.get("price_change_ratio_pct")));
            m.insert("price".into(), opt_f64(item.get("last_price")));
            m.insert("amount".into(), Value::Null);
            m.insert("float_mv".into(), Value::Null);
            m.insert("total_mv".into(), Value::Null);
            m.insert("turnover".into(), Value::Null);
            m.insert("seal_amt".into(), opt_f64(item.get("seal_money")));
            m.insert(
                "first_seal".into(),
                norm_hhmmss(&as_str(item.get("limit_up_time"))),
            );
            m.insert("last_seal".into(), Value::Null);
            m.insert(
                "break_count".into(),
                as_i64(item.get("open_times"))
                    .map(Value::from)
                    .unwrap_or(Value::Null),
            );
            m.insert("up_count".into(), Value::Null);
            m.insert(
                "consecutive".into(),
                as_i64(item.get("continue_day_cnt"))
                    .map(Value::from)
                    .unwrap_or(Value::Null),
            );
            m.insert("industry".into(), Value::Null);
            let reason = as_str(item.get("limit_up_reason"));
            m.insert(
                "up_reason".into(),
                if reason.is_empty() {
                    Value::Null
                } else {
                    Value::from(reason)
                },
            );
        }
        PoolKind::Break => {
            m.insert("pct".into(), opt_f64(item.get("price_change_ratio_pct")));
            m.insert("price".into(), opt_f64(item.get("last_price")));
            m.insert("limit_price".into(), Value::Null);
            m.insert("amount".into(), opt_f64(item.get("turnover")));
            m.insert("float_mv".into(), Value::Null);
            m.insert("total_mv".into(), Value::Null);
            m.insert("turnover".into(), opt_f64(item.get("turnover_ratio_pct")));
            m.insert(
                "first_seal".into(),
                norm_hhmmss(&as_str(item.get("first_seal_time"))),
            );
            m.insert(
                "break_count".into(),
                as_i64(item.get("open_times"))
                    .map(Value::from)
                    .unwrap_or(Value::Null),
            );
            m.insert("amplitude".into(), Value::Null);
            m.insert("industry".into(), Value::Null);
        }
        PoolKind::Down => {
            m.insert("pct".into(), opt_f64(item.get("price_change_ratio_pct")));
            m.insert("price".into(), opt_f64(item.get("last_price")));
            m.insert("amount".into(), Value::Null);
            m.insert("float_mv".into(), Value::Null);
            m.insert("total_mv".into(), Value::Null);
            m.insert("turnover".into(), opt_f64(item.get("turnover_ratio_pct")));
            m.insert("seal_amt".into(), Value::Null);
            m.insert(
                "seal_time".into(),
                norm_hhmmss(&as_str(item.get("last_limit_time"))),
            );
            m.insert("break_count".into(), Value::Null);
            m.insert("industry".into(), Value::Null);
        }
    }
    Some(m)
}

async fn fetch_pool_date(
    client: &AsyncClient,
    kind: PoolKind,
    d: &str,
    date_ms: i64,
) -> Result<Vec<RowMap>, String> {
    const PAGE_SIZE: i64 = 200;
    let mut out: Vec<RowMap> = Vec::new();
    let mut page = 1i64;
    let mut pages = 1i64;
    loop {
        let data = fetch_pool_page(client, kind, date_ms, page, PAGE_SIZE).await?;
        if page == 1 {
            pages = data
                .get("pagination")
                .and_then(|p| p.get("pages"))
                .and_then(|v| as_i64(Some(v)))
                .unwrap_or(1)
                .clamp(1, 100);
        }
        let items = data
            .get("item")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            break;
        }
        for it in &items {
            if let Some(row) = map_pool_item(kind, d, it) {
                out.push(row);
            }
        }
        if page >= pages {
            break;
        }
        page += 1;
    }
    Ok(out)
}

fn configured_limit(state: &AppState, limit: Option<usize>) -> Option<usize> {
    if limit.is_some() {
        return limit;
    }
    let raw = state.config.ths_limit_codes.trim();
    if raw.is_empty() {
        return None;
    }
    raw.parse::<usize>().ok().filter(|n| *n > 0)
}

/// 全市场按年回补涨/炸/跌停池（Fuyao 按交易日分页拉取）。
///
/// `limit` 仅用于测试/限制，语义对齐原实现：只保留股票池前 N 只代码，且不写
/// `fetch:ths_backfill:<year>` 完成标记。
pub async fn backfill_year(
    state: &AppState,
    year: i32,
    limit: Option<usize>,
    force: bool,
) -> Value {
    let limit = configured_limit(state, limit);
    let limited = limit.is_some();
    let ykey = year.to_string();
    if !limited
        && !force
        && crate::db::get_fetch_meta(&state.db, &ykey, "ths_backfill")
            .await
            .ok()
            .flatten()
            .is_some()
    {
        return json!({"status": "cached", "year": year});
    }
    let Some(client) = state.ths.as_ref() else {
        return json!({"status": "unavailable", "year": year});
    };

    let stock_list = crate::store::get_stock_list(&state.db)
        .await
        .unwrap_or_default();
    let name_map: HashMap<String, String> = stock_list
        .iter()
        .filter_map(|r| {
            let c = r.get("code").and_then(Value::as_str)?;
            let n = r.get("name").and_then(Value::as_str).unwrap_or("");
            Some((c.to_string(), n.to_string()))
        })
        .collect();
    let allowed: Option<HashSet<String>> = limit.map(|n| {
        stock_list
            .iter()
            .take(n)
            .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
            .collect()
    });

    let mut dates = crate::store::get_calendar_year(&state.db, year)
        .await
        .unwrap_or_default();
    if dates.is_empty() {
        if let Err(e) = crate::calendar::fetch_and_save_calendar_year(state, year).await {
            tracing::warn!("thsdk 回填 {year} 交易日历不可用：{e}");
        }
        dates = crate::store::get_calendar_year(&state.db, year)
            .await
            .unwrap_or_default();
    }
    let today = crate::time::today_ymd();
    dates.retain(|d| d.as_str() <= today.as_str());
    if dates.is_empty() {
        tracing::warn!("thsdk 回填 {year} 无可用交易日历，跳过且不写完成标记");
        return json!({"status": "ok", "year": year, "up": 0, "br": 0, "dn": 0});
    }

    let mut ups: Vec<RowMap> = Vec::new();
    let mut brs: Vec<RowMap> = Vec::new();
    let mut dns: Vec<RowMap> = Vec::new();
    for d in &dates {
        let Some(date_ms) = ymd_to_ms_cn_str(d) else {
            continue;
        };
        for (kind, bucket) in [
            (PoolKind::Up, &mut ups),
            (PoolKind::Break, &mut brs),
            (PoolKind::Down, &mut dns),
        ] {
            match fetch_pool_date(client, kind, d, date_ms).await {
                Ok(mut rows) => {
                    if let Some(allow) = &allowed {
                        rows.retain(|r| {
                            r.get("code")
                                .and_then(Value::as_str)
                                .map(|c| allow.contains(c))
                                .unwrap_or(false)
                        });
                    }
                    for r in rows.iter_mut() {
                        let code = r.get("code").and_then(Value::as_str).unwrap_or("");
                        let cur_name = r.get("name").and_then(Value::as_str).unwrap_or("");
                        if cur_name.is_empty() {
                            if let Some(n) = name_map.get(code) {
                                if !n.is_empty() {
                                    r.insert("name".into(), Value::from(n.clone()));
                                }
                            }
                        }
                    }
                    bucket.extend(rows);
                }
                Err(e) => {
                    let msg: String = e.chars().take(160).collect();
                    let label = match kind {
                        PoolKind::Up => "涨停池",
                        PoolKind::Break => "炸板池",
                        PoolKind::Down => "跌停池",
                    };
                    tracing::warn!("同花顺 Fuyao {label} {d} 拉取失败：{msg}");
                }
            }
        }
    }

    if !ups.is_empty() {
        if let Err(e) =
            crate::store::save_pool(&state.db, "limit_up_pool", &ups, &["date", "code"]).await
        {
            tracing::warn!("同花顺 Fuyao 涨停池写入失败：{e}");
        }
    }
    if !brs.is_empty() {
        if let Err(e) =
            crate::store::save_pool(&state.db, "break_pool", &brs, &["date", "code"]).await
        {
            tracing::warn!("同花顺 Fuyao 炸板池写入失败：{e}");
        }
    }
    if !dns.is_empty() {
        if let Err(e) =
            crate::store::save_pool(&state.db, "limit_down_pool", &dns, &["date", "code"]).await
        {
            tracing::warn!("同花顺 Fuyao 跌停池写入失败：{e}");
        }
    }
    if !limited {
        let _ = crate::db::set_fetch_meta(&state.db, &ykey, "ths_backfill").await;
    }
    tracing::info!(
        "thsdk 回填 {}（Fuyao，limited={limited}）：涨停 {} 只次 / 炸板 {} / 跌停 {}",
        ykey,
        ups.len(),
        brs.len(),
        dns.len()
    );
    json!({
        "status": "ok",
        "year": year,
        "up": ups.len(),
        "br": brs.len(),
        "dn": dns.len(),
    })
}

/// 确保某历史交易日池已入库：`cached` / `no_data` / `unavailable`（对齐原 `ensure_history`）。
pub async fn ensure_history(state: &AppState, d: &str) -> &'static str {
    if crate::store::pool_exists(&state.db, "limit_up", d)
        .await
        .unwrap_or(false)
    {
        return "cached";
    }
    if state.ths.is_none() {
        return "unavailable";
    }
    let ykey = &d[..d.len().min(4)];
    let Ok(year) = ykey.parse::<i32>() else {
        return "unavailable";
    };
    let done = crate::db::get_fetch_meta(&state.db, ykey, "ths_backfill")
        .await
        .ok()
        .flatten()
        .is_some();
    if !done {
        let _ = backfill_year(state, year, None, false).await;
        if crate::store::pool_exists(&state.db, "limit_up", d)
            .await
            .unwrap_or(false)
        {
            return "cached";
        }
        return "no_data";
    }
    if !crate::store::pool_exists(&state.db, "limit_up", d)
        .await
        .unwrap_or(false)
    {
        let _ = backfill_year(state, year, None, true).await;
        if crate::store::pool_exists(&state.db, "limit_up", d)
            .await
            .unwrap_or(false)
        {
            return "cached";
        }
    }
    "no_data"
}

/// 将 `special_data_anomaly_analysis_list` 的简单映射也暴露给测试/诊断。
pub fn owned_map(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use axum::extract::{Query, State};
    use axum::http::HeaderMap;
    use axum::routing::get;
    use axum::{Json, Router};

    #[derive(Default)]
    struct MockCfg {
        price_calls: AtomicUsize,
        pool_calls: AtomicUsize,
    }

    async fn check_key(headers: &HeaderMap) -> bool {
        headers.get("x-api-key").and_then(|v| v.to_str().ok()) == Some("test-key")
    }

    async fn prices(
        State(cfg): State<Arc<MockCfg>>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        if !check_key(&headers).await {
            return Json(json!({"code": 4001, "message": "unauthorized", "data": null}));
        }
        cfg.price_calls.fetch_add(1, Ordering::SeqCst);
        let code = q.get("thscode").cloned().unwrap_or_default();
        let adjust = q.get("adjust").cloned().unwrap_or_default();
        assert_eq!(q.get("interval").map(String::as_str), Some("1d"));
        assert_eq!(adjust, "none");
        assert_eq!(code, "600000.SH");
        let d1 = crate::time::parse_ymd("20260105").unwrap();
        let d2 = crate::time::parse_ymd("20260106").unwrap();
        Json(json!({
            "code": 0,
            "message": "success",
            "data": {
                "timestamp": ymd_to_ms_cn(d2),
                "item": [
                    {
                        "date_ms": ymd_to_ms_cn(d2),
                        "open_price": 10.4, "high_price": 10.8,
                        "low_price": 10.2, "close_price": 10.6,
                        "volume": 120.0, "turnover": 1272.0
                    },
                    {
                        "date_ms": ymd_to_ms_cn(d1),
                        "open_price": 10.0, "high_price": 10.5,
                        "low_price": 9.9, "close_price": 10.3,
                        "volume": 100.0, "turnover": 1030.0
                    }
                ]
            }
        }))
    }

    async fn hot(
        State(_cfg): State<Arc<MockCfg>>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        if !check_key(&headers).await {
            return Json(json!({"code": 4001, "message": "unauthorized", "data": null}));
        }
        assert_eq!(q.get("period").map(String::as_str), Some("day"));
        Json(json!({
            "code": 0, "message": "success",
            "data": {
                "timestamp": 1748102400000i64,
                "item": [
                    {"thscode":"830799.BJ","ticker":"830799","name":"北交","rank":1,"rank_change":0},
                    {"thscode":"600000.SH","ticker":"600000","name":"浦发银行","rank":2,"rank_change":3},
                    {"thscode":"000001.SZ","ticker":"000001","name":"平安银行","rank":3,"rank_change":-1}
                ]
            }
        }))
    }

    async fn anomaly(State(_cfg): State<Arc<MockCfg>>, headers: HeaderMap) -> Json<Value> {
        if !check_key(&headers).await {
            return Json(json!({"code": 4001, "message": "unauthorized", "data": null}));
        }
        Json(json!({
            "code": 0, "message": "success",
            "data": {
                "timestamp": 1751260800000i64,
                "item": [
                    {
                        "stock_name": "贵州茅台", "analysis_content": "白酒大涨异动",
                        "keyword_list": ["白酒", "消费"], "thscode": "600519.SH",
                        "tag_name": "大涨"
                    },
                    {
                        "stock_name": "北交样本", "analysis_content": "排除",
                        "keyword_list": [], "thscode": "830799.BJ",
                        "tag_name": "大涨"
                    }
                ]
            }
        }))
    }

    async fn pool_common(
        cfg: Arc<MockCfg>,
        headers: HeaderMap,
        q: HashMap<String, String>,
        kind: &str,
    ) -> Json<Value> {
        if !check_key(&headers).await {
            return Json(json!({"code": 4001, "message": "unauthorized", "data": null}));
        }
        cfg.pool_calls.fetch_add(1, Ordering::SeqCst);
        let page = q
            .get("page")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(1);
        let date_ms = q
            .get("date_ms")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let item = match kind {
            "up" => json!({
                "thscode":"600000.SH","ticker":"600000","name":"浦发银行",
                "last_price":10.5,"price_change_ratio_pct":10.0,
                "limit_up_time":"09:34","limit_up_reason":"银行",
                "continue_day_text":"2连板","continue_day_cnt":2,
                "seal_money":123456.0,"max_seal_money":200000.0,"open_times":1
            }),
            "break" => json!({
                "thscode":"000001.SZ","ticker":"000001","name":"平安银行",
                "last_price":9.8,"price_change_ratio_pct":5.2,
                "open_times":3,"turnover_ratio_pct":8.1,"turnover":1250000000.0,
                "first_seal_time":"09:39","last_seal_time":"13:57"
            }),
            _ => json!({
                "thscode":"600001.SH","ticker":"600001","name":"邯郸钢铁",
                "last_price":4.2,"price_change_ratio_pct":-10.0,
                "first_limit_time":"09:35","last_limit_time":"14:56",
                "turnover_ratio_pct":4.2
            }),
        };
        let mut item = item;
        if let Value::Object(m) = &mut item {
            if kind == "up" && page == 2 {
                m.insert("ticker".into(), json!("600002"));
                m.insert("name".into(), json!("齐鲁石化"));
                m.insert("thscode".into(), json!("600002.SH"));
            }
        }
        let pages = if kind == "up" { 2 } else { 1 };
        Json(json!({
            "code": 0, "message": "success",
            "data": {
                "timestamp": date_ms,
                "pagination": {"total": 2, "pages": pages, "size": 200, "page": page},
                "item": [item]
            }
        }))
    }

    async fn up_pool(
        State(cfg): State<Arc<MockCfg>>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        pool_common(cfg, headers, q, "up").await
    }
    async fn break_pool(
        State(cfg): State<Arc<MockCfg>>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        pool_common(cfg, headers, q, "break").await
    }
    async fn down_pool(
        State(cfg): State<Arc<MockCfg>>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        pool_common(cfg, headers, q, "down").await
    }

    async fn start_mock() -> (String, Arc<MockCfg>, tokio::task::JoinHandle<()>) {
        let cfg = Arc::new(MockCfg::default());
        let app = Router::new()
            .route("/api/a-share/prices/historical", get(prices))
            .route("/api/a-share/special-data/hot-stock-list", get(hot))
            .route(
                "/api/a-share/special-data/anomaly-analysis-list",
                get(anomaly),
            )
            .route("/api/a-share/special-data/limit-up-pool", get(up_pool))
            .route(
                "/api/a-share/special-data/limit-break-pool",
                get(break_pool),
            )
            .route("/api/a-share/special-data/limit-down-pool", get(down_pool))
            .with_state(cfg.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), cfg, server)
    }

    async fn test_state(tag: &str, base_url: &str) -> AppState {
        let dir = std::env::temp_dir().join(format!(
            "oneday-ths-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg =
            crate::config::Config::for_test(&dir, format!("sqlite://{}/stock.db", dir.display()));
        cfg.hithink_api_key = "test-key".into();
        cfg.hithink_base_url = base_url.to_string();
        cfg.fetch_timeout = 5;
        AppState::new(cfg).await.unwrap()
    }

    #[test]
    fn thscode_and_time_helpers_match_market_mapping() {
        assert_eq!(thscode("600000").as_deref(), Some("600000.SH"));
        assert_eq!(thscode("000001").as_deref(), Some("000001.SZ"));
        assert_eq!(thscode("300750").as_deref(), Some("300750.SZ"));
        assert_eq!(thscode("900901").as_deref(), Some("900901.SH"));
        assert_eq!(thscode("830799"), None);
        assert_eq!(thscode("920001"), None);
        assert_eq!(thscode("510300"), None);
        assert_eq!(norm_hhmmss("09:34"), json!("093400"));
        assert_eq!(norm_hhmmss("14:56:01"), json!("145601"));
        assert_eq!(norm_hhmmss(""), Value::Null);
        let ms = ymd_to_ms_cn_str("20260105").unwrap();
        assert_eq!(ms_to_cn_date(ms).as_deref(), Some("20260105"));
        assert_eq!(
            ms_to_cn_datetime(ms).as_deref(),
            Some("2026-01-05 00:00:00")
        );
        assert!(build_client(&ThsSettings::default()).unwrap().is_none());
    }

    #[tokio::test]
    async fn fuyao_klines_popularity_and_changes_mapping() {
        let (base, cfg, server) = start_mock().await;
        let state = test_state("map", &base).await;
        let client = state.ths.as_ref().unwrap();

        let rows = fetch_klines(
            client,
            "600000",
            crate::time::parse_ymd("20260105").unwrap(),
            crate::time::parse_ymd("20260106").unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["date"], "20260105");
        assert_eq!(rows[0]["open"], 10.0);
        assert_eq!(rows[0]["close"], 10.3);
        assert_eq!(rows[0]["amount"], 1030.0);
        assert_eq!(rows[1]["date"], "20260106");
        assert_eq!(rows[1]["volume"], 120.0);
        assert!(!rows
            .iter()
            .any(|r| r.contains_key("turnover") && r["turnover"].is_number()));
        assert!(fetch_klines(
            client,
            "830799",
            crate::time::parse_ymd("20260105").unwrap(),
            crate::time::parse_ymd("20260106").unwrap()
        )
        .await
        .unwrap()
        .is_empty());
        assert_eq!(cfg.price_calls.load(Ordering::SeqCst), 1);

        let pop = popularity_rank(client, 10).await.unwrap().unwrap();
        assert_eq!(pop["source"], "ths");
        assert_eq!(pop["total"], 2);
        assert_eq!(pop["items"][0]["code"], "600000");
        assert_eq!(pop["items"][0]["rank"], 2);
        assert_eq!(pop["items"][0]["rank_change"], 3);
        assert_eq!(pop["items"][1]["code"], "000001");
        assert_eq!(pop["items"][1]["rank_change"], -1);
        let pop1 = popularity_rank(client, 1).await.unwrap().unwrap();
        assert_eq!(pop1["items"].as_array().unwrap().len(), 1);

        let ch = market_change_events(client, 10).await.unwrap().unwrap();
        assert_eq!(ch["source"], "ths");
        assert_eq!(ch["total"], 1);
        assert_eq!(ch["items"][0]["type"], "大涨");
        assert_eq!(ch["items"][0]["codes"][0]["code"], "600519");
        assert_eq!(ch["items"][0]["news_title"], "白酒、消费");
        assert!(ch["items"][0]["published_at"]
            .as_str()
            .unwrap()
            .contains("2025-06-30"));
        let ch1 = market_change_events(client, 1).await.unwrap().unwrap();
        assert_eq!(ch1["items"].as_array().unwrap().len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn backfill_year_paginates_pools_and_ensure_history_hook() {
        let (base, cfg, server) = start_mock().await;
        let state = test_state("backfill", &base).await;
        // 两日交易日历；上游 limit-up 第一页分页为 2 页，验证分页合并。
        crate::store::save_trade_calendar(
            &state.db,
            &["20260105".to_string(), "20260106".to_string()],
            1,
        )
        .await
        .unwrap();
        crate::store::save_pool(
            &state.db,
            "limit_up_pool",
            &[serde_json::from_value(json!({
                "date":"20260105","code":"600000","name":"旧"
            }))
            .unwrap()],
            &["date", "code"],
        )
        .await
        .unwrap();
        // 已存在该年 marker 但目标日缺失时 force 重跑
        crate::db::set_fetch_meta(&state.db, "2026", "ths_backfill")
            .await
            .unwrap();
        assert_eq!(ensure_history(&state, "20260106").await, "cached");
        // 20260105 已有池，直接 cached 不再调用
        let before = cfg.pool_calls.load(Ordering::SeqCst);
        assert_eq!(ensure_history(&state, "20260105").await, "cached");
        assert_eq!(cfg.pool_calls.load(Ordering::SeqCst), before);

        let up = crate::store::get_pool(&state.db, "limit_up", "20260106", "20260106")
            .await
            .unwrap();
        let codes: Vec<&str> = up
            .iter()
            .filter_map(|r| r.get("code").and_then(Value::as_str))
            .collect();
        assert!(codes.contains(&"600000"));
        assert!(codes.contains(&"600002"));
        let row = up.iter().find(|r| r["code"] == "600000").unwrap();
        assert_eq!(row["pct"], 10.0);
        assert_eq!(row["price"], 10.5);
        assert_eq!(row["seal_amt"], 123456.0);
        assert_eq!(row["first_seal"], "093400");
        assert_eq!(row["consecutive"], 2);
        assert_eq!(row["break_count"], 1);
        assert_eq!(row["up_reason"], "银行");
        let br = crate::store::get_pool(&state.db, "break", "20260106", "20260106")
            .await
            .unwrap();
        assert_eq!(br.len(), 1);
        assert_eq!(br[0]["amount"], 1250000000.0);
        assert_eq!(br[0]["break_count"], 3);
        assert_eq!(br[0]["first_seal"], "093900");
        let dn = crate::store::get_pool(&state.db, "limit_down", "20260106", "20260106")
            .await
            .unwrap();
        assert_eq!(dn.len(), 1);
        assert_eq!(dn[0]["seal_time"], "145600");
        assert_eq!(dn[0]["turnover"], 4.2);

        // 已有年份 marker 且目标日仍缺：force 重跑一次后返回 no_data
        assert_eq!(ensure_history(&state, "20260105").await, "cached");
        server.abort();
    }

    #[tokio::test]
    async fn kline_fallback_uses_fuyao_when_tencent_empty() {
        let (base, cfg, server) = start_mock().await;
        let state = test_state("kline", &base).await;
        let start = crate::time::parse_ymd("20260105").unwrap();
        let end = crate::time::parse_ymd("20260106").unwrap();
        let tx_url = format!("{base}/fqkline");
        // 使用测试专用入口避免修改全局 TENCENT_KLINE_URL。
        let n = crate::store::ensure_kline_with_tx_url(
            &state.http,
            &state.db,
            state.ths.as_ref(),
            "600000",
            start,
            end,
            &tx_url,
        )
        .await
        .unwrap();
        assert_eq!(n, 2);
        assert_eq!(cfg.price_calls.load(Ordering::SeqCst), 1);
        let rows = crate::store::get_kline(&state.db, "600000", "20260105", "20260106")
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["date"], "20260105");
        assert_eq!(rows[0]["close"], 10.3);
        assert_eq!(rows[0]["amount"], 1030.0);
        // 无 Fuyao 客户端时（Key 未配置）仍走原腾讯失败返回空。
        assert!(crate::thsdsource::build_client(&ThsSettings::default())
            .unwrap()
            .is_none());
        server.abort();
    }

    async fn test_state_without_key(tag: &str) -> AppState {
        let dir = std::env::temp_dir().join(format!(
            "oneday-ths-nokey-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg =
            crate::config::Config::for_test(&dir, format!("sqlite://{}/stock.db", dir.display()));
        AppState::new(cfg).await.unwrap()
    }

    #[tokio::test]
    async fn old_pool_date_uses_fuyao_history_and_unavailable_without_key() {
        let (base, cfg, server) = start_mock().await;
        let state = test_state("old-pool", &base).await;
        crate::store::save_trade_calendar(&state.db, &["20240102".to_string()], 1)
            .await
            .unwrap();
        let r = crate::modules::data_admin::fetcher::ensure_pool_date(&state, "20240102")
            .await
            .unwrap();
        assert_eq!(r["date"], "20240102");
        assert_eq!(r["status"], "cached");
        assert_eq!(r["source"], "thsdk");
        assert!(cfg.pool_calls.load(Ordering::SeqCst) >= 3);
        assert!(crate::store::pool_exists(&state.db, "limit_up", "20240102")
            .await
            .unwrap());
        assert!(crate::db::get_fetch_meta(&state.db, "2024", "ths_backfill")
            .await
            .unwrap()
            .is_some());

        let no_key = test_state_without_key("pool").await;
        crate::store::save_trade_calendar(&no_key.db, &["20240102".to_string()], 1)
            .await
            .unwrap();
        let r2 = crate::modules::data_admin::fetcher::ensure_pool_date(&no_key, "20240102")
            .await
            .unwrap();
        assert_eq!(r2["status"], "unavailable");
        assert_eq!(r2["source"], "thsdk");
        server.abort();
    }
}
