//! 国家队持仓透视（对齐 `app/routers/nationaltm.py`、`app/nationaltm/{store,engine,fetch,history_trace,fix_stock}.py`）。
//!
//! 全部 20 条接口已迁移：13 条只读查询 + 7 条同步/修复/重分析后台任务。
pub mod engine;
pub mod fetch;
pub mod fix_stock;
pub mod history_trace;
pub mod jobs;
pub mod mock;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::extract::ApiPath;
use crate::response::success;
use crate::state::AppState;

/// 机构分组（与源 `nationaltm.engine.TAG_GROUPS` 一致，`*` 为通配）。
pub const TAG_GROUPS: [(&str, &[&str]); 4] = [
    ("👑 国家队核心", &["*中央汇金*", "*证券金融*", "*梧桐树*"]),
    ("🛡️ 社保大军", &["全国社保基金*"]),
    ("👴 养老金战队", &["基本养老保险基金*"]),
    ("📈 产业孵化与战略投资", &["国新投资*", "国家集成电路*"]),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/nt/groups", get(groups))
        .route("/api/nt/statuses", get(statuses))
        .route("/api/nt/confidence-levels", get(confidence_levels))
        .route("/api/nt/latest-date", get(latest_date))
        .route("/api/nt/overview", get(overview))
        .route("/api/nt/rank", get(rank))
        .route("/api/nt/history", get(history))
        .route("/api/nt/holder-portfolio", get(holder_portfolio))
        .route("/api/nt/positions", get(positions))
        .route("/api/nt/detail/{ts_code}", get(detail))
        .route("/api/nt/detail/{ts_code}/history-costs", get(history_costs))
        .route("/api/nt/repair-status", get(repair_status))
        .route("/api/nt/report-monitor", get(report_monitor))
        .merge(jobs::router())
}

/// 财报期监控：最新财报期/公告日是否为今天。
async fn report_monitor(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let today = crate::time::now_cn().date_naive();
    let today_str = today.format("%Y%m%d").to_string();
    let latest_end =
        db::fetch_scalar_str(&state.db, "SELECT MAX(end_date) FROM nt_shareholders", &[])
            .await
            .ok()
            .flatten();
    let latest_ann =
        db::fetch_scalar_str(&state.db, "SELECT MAX(ann_date) FROM nt_shareholders", &[])
            .await
            .ok()
            .flatten();
    let norm = |v: Option<String>| -> String {
        v.map(|x| x.replace('-', "").chars().take(8).collect())
            .unwrap_or_default()
    };
    let latest_end_str = norm(latest_end);
    let latest_ann_str = norm(latest_ann);
    let is_report_day = latest_end_str == today_str || latest_ann_str == today_str;
    let mut stocks_today: Vec<Value> = Vec::new();
    if is_report_day {
        if latest_end_str == today_str {
            for r in db::fetch_all(
                &state.db,
                "SELECT DISTINCT s.ts_code, b.name FROM nt_shareholders s LEFT JOIN nt_stock_basic b ON s.ts_code = b.ts_code WHERE s.end_date = ? LIMIT 50",
                &[DbVal::Text(latest_end_str.clone())],
            )
            .await
            .unwrap_or_default()
            {
                stocks_today.push(json!({"ts_code": r.get("ts_code").cloned().unwrap_or(Value::Null),
                    "name": r.get("name").and_then(Value::as_str).unwrap_or(""), "type": "end_date"}));
            }
        }
        if latest_ann_str == today_str && latest_ann_str != latest_end_str {
            for r in db::fetch_all(
                &state.db,
                "SELECT DISTINCT s.ts_code, b.name FROM nt_shareholders s LEFT JOIN nt_stock_basic b ON s.ts_code = b.ts_code WHERE s.ann_date = ? LIMIT 50",
                &[DbVal::Text(latest_ann_str.clone())],
            )
            .await
            .unwrap_or_default()
            {
                stocks_today.push(json!({"ts_code": r.get("ts_code").cloned().unwrap_or(Value::Null),
                    "name": r.get("name").and_then(Value::as_str).unwrap_or(""), "type": "ann_date"}));
            }
        }
    }
    Ok(success(json!({
        "today": today_str,
        "latest_end_date": latest_end_str,
        "latest_ann_date": latest_ann_str,
        "is_report_day": is_report_day,
        "stocks_today": stocks_today,
        "stock_count_today": stocks_today.len(),
    })))
}

fn zero_repair() -> Value {
    json!({"total_holdings": 0, "with_history_cost": 0, "need_repair": 0, "repair_rate": 0.0})
}

async fn repair_data(state: &AppState) -> AppResult<Value> {
    let need_fix = db::count(
        &state.db,
        "SELECT COUNT(DISTINCT ts_code) FROM nt_positions_analysis WHERE is_latest=1 AND cost_source LIKE '%近期估算%'",
        &[],
    )
    .await?;
    let has_hist = db::count(
        &state.db,
        "SELECT COUNT(DISTINCT ts_code) FROM nt_history_cost",
        &[],
    )
    .await?;
    let total = db::count(
        &state.db,
        "SELECT COUNT(DISTINCT ts_code) FROM nt_positions_analysis WHERE is_latest=1",
        &[],
    )
    .await?;
    Ok(json!({
        "total_holdings": total,
        "with_history_cost": has_hist,
        "need_repair": need_fix,
        "repair_rate": if total > 0 { round_to(has_hist as f64 / total as f64 * 100.0, 1) } else { 0.0 },
    }))
}

async fn repair_status(State(state): State<AppState>) -> AppResult<Json<Value>> {
    match repair_data(&state).await {
        Ok(v) => Ok(success(v)),
        Err(e) => {
            tracing::warn!(
                "repair_status 查询失败: {}",
                e.message().chars().take(100).collect::<String>()
            );
            Ok(success(zero_repair()))
        }
    }
}

const HIST_COLS: &str =
    "ts_code, holder_name, hist_cost, total_invest, total_shares, first_buy_date, calc_date, basis_date";

pub async fn nt_kline_mode(state: &AppState) -> String {
    if let Ok(Some(v)) = db::get_meta(&state.db, "nt_kline_price_mode").await {
        if !v.is_empty() {
            return v;
        }
    }
    let has = db::exists(&state.db, "SELECT 1 FROM nt_market_data LIMIT 1", &[])
        .await
        .unwrap_or(false);
    if has {
        "legacy_qfq".into()
    } else {
        "raw".into()
    }
}

pub async fn init_nt_kline_mode(state: &AppState) {
    if let Ok(Some(v)) = db::get_meta(&state.db, "nt_kline_price_mode").await {
        if !v.is_empty() {
            return;
        }
    }
    let mode = nt_kline_mode(state).await;
    let _ = db::set_meta(&state.db, "nt_kline_price_mode", &mode).await;
}

async fn series_for_code(state: &AppState, ts_code: &str) -> crate::adjust::FactorSeries {
    let code6 = ts_code.split('.').next().unwrap_or(ts_code);
    crate::store::load_factor_series(&state.db, &[code6.to_string()])
        .await
        .ok()
        .and_then(|mut m| m.remove(code6))
        .unwrap_or_default()
}

async fn attach_hist_cost_latest(
    rows: Vec<crate::db::RowMap>,
    series: &crate::adjust::FactorSeries,
) -> Vec<Value> {
    let latest = if series.latest() == 0.0 {
        1.0
    } else {
        series.latest()
    };
    rows.into_iter()
        .map(|mut r| {
            let basis = r
                .get("basis_date")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    r.get("first_buy_date")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| {
                    r.get("calc_date")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                })
                .map(|s| {
                    if s.len() >= 10 && s.as_bytes().get(4) == Some(&b'-') {
                        s[..10].replace('-', "")
                    } else {
                        s.replace('-', "")
                    }
                })
                .unwrap_or_default();
            let hc = match r.get("hist_cost") {
                Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
                Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
                _ => None,
            };
            let val = hc.map(|h| {
                let ratio = if basis.is_empty() {
                    1.0
                } else {
                    series.at(&basis) / latest
                };
                crate::modules::common::py_round(h * ratio, 4)
            });
            r.insert(
                "hist_cost_latest".into(),
                val.map(Value::from).unwrap_or(Value::Null),
            );
            Value::Object(r)
        })
        .collect()
}

async fn stock_detail(state: &AppState, code: &str) -> AppResult<Value> {
    let positions = db::fetch_all(
        &state.db,
        "SELECT a.*, b.name FROM nt_positions_analysis a LEFT JOIN nt_stock_basic b ON a.ts_code = b.ts_code \
         WHERE a.ts_code = ? AND a.is_latest = 1 ORDER BY a.holder_name",
        &[DbVal::text(code)],
    )
    .await?;
    let fundamentals = db::fetch_one(
        &state.db,
        "SELECT * FROM nt_stock_fundamentals WHERE ts_code = ?",
        &[DbVal::text(code)],
    )
    .await?;
    let start = (crate::time::now_cn().date_naive() - chrono::Duration::days(1095))
        .format("%Y%m%d")
        .to_string();
    let raw_klines = db::fetch_all(
        &state.db,
        "SELECT trade_date, open, high, low, close, volume, amount FROM nt_market_data \
         WHERE ts_code = ? AND trade_date >= ? ORDER BY trade_date",
        &[DbVal::text(code), DbVal::Text(start.clone())],
    )
    .await?;
    let series = series_for_code(state, code).await;
    let anchor = series.latest();
    let prev = db::fetch_one(
        &state.db,
        "SELECT trade_date, close FROM nt_market_data WHERE ts_code = ? AND trade_date < ? ORDER BY trade_date DESC LIMIT 1",
        &[DbVal::text(code), DbVal::Text(start)],
    ).await?;
    let mut prev_date = prev
        .as_ref()
        .and_then(|p| p.get("trade_date").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let mut prev_close = prev
        .as_ref()
        .and_then(|p| p.get("close").and_then(Value::as_f64));
    let mut klines: Vec<Value> = Vec::new();
    for r in raw_klines {
        let d = r
            .get("trade_date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let f = series.at(&d);
        let mut out = serde_json::Map::new();
        out.insert("trade_date".into(), json!(d));
        for col in ["open", "high", "low", "close"] {
            let raw_v = r.get(col).and_then(Value::as_f64);
            let adj_v = raw_v.map(|v| {
                let p = if anchor != 0.0 { v * f / anchor } else { v };
                crate::adjust::round_price(Some(p)).unwrap_or(p)
            });
            out.insert(col.into(), adj_v.map(Value::from).unwrap_or(Value::Null));
        }
        out.insert(
            "volume".into(),
            r.get("volume").cloned().unwrap_or(Value::Null),
        );
        out.insert(
            "amount".into(),
            r.get("amount").cloned().unwrap_or(Value::Null),
        );
        for col in ["open", "high", "low", "close"] {
            out.insert(
                format!("raw_{col}"),
                r.get(col).cloned().unwrap_or(Value::Null),
            );
        }
        let ref_close = crate::adjust::reference_prev_close(prev_close, &prev_date, &d, &series);
        let pct = crate::adjust::pct_vs_ref(r.get("close").and_then(Value::as_f64), ref_close);
        out.insert(
            "ref_close".into(),
            ref_close.map(Value::from).unwrap_or(Value::Null),
        );
        out.insert("pct".into(), pct.map(Value::from).unwrap_or(Value::Null));
        prev_date = d;
        prev_close = r.get("close").and_then(Value::as_f64);
        klines.push(Value::Object(out));
    }
    let history_rows = db::fetch_all(
        &state.db,
        &format!("SELECT {HIST_COLS} FROM nt_history_cost WHERE ts_code = ? ORDER BY holder_name"),
        &[DbVal::text(code)],
    )
    .await?;
    let history_costs = attach_hist_cost_latest(history_rows, &series).await;
    Ok(json!({
        "positions": positions,
        "fundamentals": fundamentals.unwrap_or_default(),
        "klines": klines,
        "history_costs": history_costs,
    }))
}

async fn detail(
    State(state): State<AppState>,
    ApiPath(ts_code): ApiPath<String>,
) -> AppResult<Json<Value>> {
    if crate::codes::is_bj_ts_code(&ts_code) {
        return Err(crate::error::AppError::bad_request(crate::codes::BJ_REJECT));
    }
    match stock_detail(&state, &ts_code).await {
        Ok(v) => Ok(success(v)),
        Err(e) => {
            let msg: String = e.message().chars().take(200).collect();
            Ok(success(
                json!({"positions": [], "fundamentals": {}, "klines": [], "history_costs": [], "error": msg}),
            ))
        }
    }
}

async fn history_costs(
    State(state): State<AppState>,
    ApiPath(ts_code): ApiPath<String>,
) -> AppResult<Json<Value>> {
    if crate::codes::is_bj_ts_code(&ts_code) {
        return Err(crate::error::AppError::bad_request(crate::codes::BJ_REJECT));
    }
    let rows = db::fetch_all(
        &state.db,
        &format!("SELECT {HIST_COLS} FROM nt_history_cost WHERE ts_code = ? ORDER BY holder_name"),
        &[DbVal::text(&ts_code)],
    )
    .await
    .unwrap_or_default();
    let series = series_for_code(&state, &ts_code).await;
    Ok(success(json!({
        "costs": attach_hist_cost_latest(rows, &series).await
    })))
}

#[derive(Debug, serde::Deserialize)]
struct PositionsQuery {
    #[serde(default)]
    group: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    search: String,
    #[serde(default = "one_i")]
    page: i64,
    #[serde(default = "fifty_i")]
    page_size: i64,
    #[serde(default = "profit_rate_default")]
    sort_by: String,
    #[serde(default = "desc_default")]
    sort_dir: String,
    #[serde(default)]
    confidence: String,
    #[serde(default)]
    holder: String,
}
fn one_i() -> i64 {
    1
}
fn fifty_i() -> i64 {
    50
}
fn profit_rate_default() -> String {
    "profit_rate".into()
}
fn desc_default() -> String {
    "desc".into()
}

async fn positions(
    State(state): State<AppState>,
    crate::extract::ApiQuery(q): crate::extract::ApiQuery<PositionsQuery>,
) -> AppResult<Json<Value>> {
    if q.page < 1 {
        return Err(crate::error::AppError::unprocessable(
            "page: Input should be greater than or equal to 1",
        ));
    }
    if q.page_size < 1 {
        return Err(crate::error::AppError::unprocessable(
            "page_size: Input should be greater than or equal to 1",
        ));
    }
    if q.page_size > 200 {
        return Err(crate::error::AppError::unprocessable(
            "page_size: Input should be less than or equal to 200",
        ));
    }
    let status_list = split_csv(&q.status);
    let conf_list = split_csv(&q.confidence);
    let mut sql = String::from(
        "SELECT a.ts_code, b.name, a.holder_name, a.period_end, a.hold_amount, a.est_cost, a.est_cost_opt, \
         a.est_cost_con, a.curr_price, a.profit_rate, a.profit_rate_opt, a.profit_rate_con, a.status, \
         a.cost_source, a.confidence, a.first_buy_date, a.change_analysis, a.update_time, \
         (SELECT MAX(s.ann_date) FROM nt_shareholders s WHERE s.ts_code = a.ts_code \
          AND s.holder_name = a.holder_name AND s.end_date = a.period_end) AS ann_date \
         FROM nt_positions_analysis a LEFT JOIN nt_stock_basic b ON a.ts_code = b.ts_code \
         WHERE a.is_latest = 1",
    );
    let mut binds: Vec<DbVal> = Vec::new();
    if !q.holder.is_empty() {
        sql.push_str(" AND a.holder_name = ?");
        binds.push(DbVal::text(&q.holder));
    } else if !q.group.is_empty() && q.group != "(全部)" {
        if let Some((_, patterns)) = TAG_GROUPS.iter().find(|(g, _)| *g == q.group) {
            if !patterns.is_empty() {
                let parts: Vec<&str> = patterns.iter().map(|_| "a.holder_name LIKE ?").collect();
                sql.push_str(&format!(" AND ({})", parts.join(" OR ")));
                for pat in patterns.iter() {
                    binds.push(DbVal::Text(format!("%{}%", pat.replace('*', ""))));
                }
            }
        }
    }
    if let Some(list) = &status_list {
        sql.push_str(&format!(
            " AND a.status IN ({})",
            vec!["?"; list.len()].join(",")
        ));
        for x in list {
            binds.push(DbVal::text(x));
        }
    }
    if let Some(list) = &conf_list {
        sql.push_str(&format!(
            " AND a.confidence IN ({})",
            vec!["?"; list.len()].join(",")
        ));
        for x in list {
            binds.push(DbVal::text(x));
        }
    }
    if !q.search.is_empty() {
        sql.push_str(" AND (a.ts_code LIKE ? OR b.name LIKE ?)");
        binds.push(DbVal::Text(format!("%{}%", q.search)));
        binds.push(DbVal::Text(format!("%{}%", q.search)));
    }
    const VALID_SORT: [&str; 10] = [
        "profit_rate",
        "hold_amount",
        "est_cost",
        "curr_price",
        "period_end",
        "holder_name",
        "ts_code",
        "status",
        "ann_date",
        "first_buy_date",
    ];
    let sort_by = if VALID_SORT.contains(&q.sort_by.as_str()) {
        q.sort_by.clone()
    } else {
        "profit_rate".into()
    };
    let sort_dir = if q.sort_dir.to_lowercase() == "asc" {
        "asc"
    } else {
        "desc"
    };
    let order_col = if sort_by == "ann_date" {
        "ann_date".to_string()
    } else {
        format!("a.{sort_by}")
    };
    sql.push_str(&format!(" ORDER BY {order_col} {sort_dir}, a.ts_code"));

    let total = match db::count(
        &state.db,
        &format!("SELECT COUNT(*) FROM ({sql}) sub"),
        &binds,
    )
    .await
    {
        Ok(n) => n,
        Err(e) => {
            return Ok(success(
                json!({"items": [], "pagination": {"page": q.page, "page_size": q.page_size, "total": 0, "pages": 0}, "error": e.message().chars().take(200).collect::<String>()}),
            ));
        }
    };
    let mut page_binds = binds.clone();
    page_binds.push(DbVal::Int(q.page_size));
    page_binds.push(DbVal::Int((q.page - 1) * q.page_size));
    let mut items = match db::fetch_all(&state.db, &format!("{sql} LIMIT ? OFFSET ?"), &page_binds)
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return Ok(success(
                json!({"items": [], "pagination": {"page": q.page, "page_size": q.page_size, "total": 0, "pages": 0}, "error": e.message().chars().take(200).collect::<String>()}),
            ));
        }
    };

    if !items.is_empty() {
        let mut holders: Vec<String> = items
            .iter()
            .filter_map(|r| {
                r.get("holder_name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        holders.sort();
        holders.dedup();
        if !holders.is_empty() {
            let ph = vec!["?"; holders.len()].join(",");
            let hbinds: Vec<DbVal> = holders.iter().map(DbVal::text).collect();
            let totals = db::fetch_all(
                &state.db,
                &format!("SELECT holder_name, SUM(hold_amount * 10000 * curr_price) AS total_mv FROM nt_positions_analysis WHERE is_latest = 1 AND holder_name IN ({ph}) GROUP BY holder_name"),
                &hbinds,
            )
            .await
            .unwrap_or_default();
            let total_map: std::collections::HashMap<String, f64> = totals
                .into_iter()
                .filter_map(|r| {
                    let h = r.get("holder_name").and_then(Value::as_str)?.to_string();
                    let v = r.get("total_mv").and_then(Value::as_f64).unwrap_or(0.0);
                    Some((h, v))
                })
                .collect();
            for r in items.iter_mut() {
                let h = r
                    .get("holder_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let mv = r.get("hold_amount").and_then(Value::as_f64).unwrap_or(0.0)
                    * 10000.0
                    * r.get("curr_price").and_then(Value::as_f64).unwrap_or(0.0);
                let denom = total_map.get(&h).copied().unwrap_or(0.0);
                r.insert(
                    "hold_weight".into(),
                    json!(if denom > 0.0 { mv / denom } else { 0.0 }),
                );
            }
        }
    }
    let pages = (total + q.page_size - 1) / q.page_size;
    Ok(success(json!({
        "items": items,
        "pagination": {"page": q.page, "page_size": q.page_size, "total": total, "pages": pages},
    })))
}

#[derive(Debug, serde::Deserialize, Default)]
struct HolderQuery {
    #[serde(default)]
    holder: Option<String>,
    #[serde(default)]
    status: String,
    #[serde(default)]
    confidence: String,
}

fn round4(x: f64) -> f64 {
    round_to(x, 4)
}

async fn holder_portfolio(
    State(state): State<AppState>,
    crate::extract::ApiQuery(q): crate::extract::ApiQuery<HolderQuery>,
) -> AppResult<Json<Value>> {
    let holder = match q.holder {
        None => {
            return Err(crate::error::AppError::unprocessable(
                "holder: Field required",
            ))
        }
        Some(h) if h.is_empty() => {
            return Err(crate::error::AppError::unprocessable(
                "holder: String should have at least 1 character",
            ))
        }
        Some(h) => h,
    };
    let status_list = split_csv(&q.status);
    let conf_list = split_csv(&q.confidence);
    let mut sql = String::from(
        "SELECT a.ts_code, b.name, a.holder_name, a.period_end, a.hold_amount, a.est_cost, a.curr_price, \
         a.profit_rate, a.status, (a.hold_amount * 10000 * a.curr_price) AS position_val, \
         (a.hold_amount * 10000 * (a.curr_price - a.est_cost)) AS profit_val \
         FROM nt_positions_analysis a LEFT JOIN nt_stock_basic b ON a.ts_code = b.ts_code \
         WHERE a.is_latest = 1 AND a.holder_name = ?",
    );
    let mut binds: Vec<DbVal> = vec![DbVal::text(&holder)];
    if let Some(list) = &status_list {
        sql.push_str(&format!(
            " AND a.status IN ({})",
            vec!["?"; list.len()].join(",")
        ));
        for x in list {
            binds.push(DbVal::text(x));
        }
    }
    if let Some(list) = &conf_list {
        sql.push_str(&format!(
            " AND a.confidence IN ({})",
            vec!["?"; list.len()].join(",")
        ));
        for x in list {
            binds.push(DbVal::text(x));
        }
    }
    sql.push_str(" ORDER BY position_val DESC");
    let rows = match db::fetch_all(&state.db, &sql, &binds).await {
        Ok(r) => r,
        Err(e) => {
            return Ok(success(json!({
                "holder": holder, "total_holdings": 0, "total_position_yi": 0.0,
                "total_cost_yi": 0.0, "total_profit_yi": 0.0, "position_yield": 0.0,
                "items": [], "error": e.message().chars().take(200).collect::<String>(),
            })));
        }
    };
    let num = |r: &RowMap, k: &str| r.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let total_mv: f64 = rows.iter().map(|r| num(r, "position_val")).sum();
    let total_cost: f64 = rows
        .iter()
        .map(|r| num(r, "hold_amount") * 10000.0 * num(r, "est_cost"))
        .sum();
    let total_profit: f64 = rows.iter().map(|r| num(r, "profit_val")).sum();
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mv = num(r, "position_val");
            json!({
                "ts_code": r.get("ts_code").cloned().unwrap_or(Value::Null),
                "name": r.get("name").and_then(Value::as_str).unwrap_or(""),
                "holder_name": r.get("holder_name").cloned().unwrap_or(Value::Null),
                "hold_amount": num(r, "hold_amount"),
                "est_cost": num(r, "est_cost"),
                "curr_price": num(r, "curr_price"),
                "profit_rate": num(r, "profit_rate"),
                "status": r.get("status").and_then(Value::as_str).unwrap_or(""),
                "position_value": mv,
                "position_value_yi": round4(mv / 1e8),
                "profit_yi": round4(num(r, "profit_val") / 1e8),
                "proportion": if total_mv > 0.0 { mv / total_mv } else { 0.0 },
                "proportion_pct": if total_mv > 0.0 { round_to(mv / total_mv * 100.0, 2) } else { 0.0 },
            })
        })
        .collect();
    Ok(success(json!({
        "holder": holder,
        "total_holdings": items.len(),
        "total_position_yi": round4(total_mv / 1e8),
        "total_cost_yi": round4(total_cost / 1e8),
        "total_profit_yi": round4(total_profit / 1e8),
        "position_yield": if total_cost > 0.0 { round_to(total_profit / total_cost * 100.0, 2) } else { 0.0 },
        "items": items,
    })))
}

#[derive(Debug, serde::Deserialize, Default)]
struct HistoryQuery {
    #[serde(default)]
    ts_code: Option<String>,
    #[serde(default)]
    holder: Option<String>,
}

async fn history(
    State(state): State<AppState>,
    crate::extract::ApiQuery(q): crate::extract::ApiQuery<HistoryQuery>,
) -> AppResult<Json<Value>> {
    let ts_code = q
        .ts_code
        .ok_or_else(|| crate::error::AppError::unprocessable("ts_code: Field required"))?;
    let holder = q
        .holder
        .ok_or_else(|| crate::error::AppError::unprocessable("holder: Field required"))?;
    if crate::codes::is_bj_ts_code(&ts_code) {
        return Err(crate::error::AppError::bad_request(crate::codes::BJ_REJECT));
    }
    let rows = db::fetch_all(
        &state.db,
        "SELECT * FROM nt_positions_analysis WHERE ts_code = ? AND holder_name = ? ORDER BY period_end ASC",
        &[DbVal::text(&ts_code), DbVal::text(&holder)],
    )
    .await
    .unwrap_or_default();
    Ok(success(json!({"history": rows})))
}

#[derive(Debug, serde::Deserialize)]
struct RankQuery {
    #[serde(default = "ten_i")]
    limit: i64,
    #[serde(default = "total_profit_default")]
    sort_by: String,
}
fn ten_i() -> i64 {
    10
}
fn total_profit_default() -> String {
    "total_profit".into()
}

async fn rank(
    State(state): State<AppState>,
    crate::extract::ApiQuery(q): crate::extract::ApiQuery<RankQuery>,
) -> AppResult<Json<Value>> {
    if q.limit < 1 {
        return Err(crate::error::AppError::unprocessable(
            "limit: Input should be greater than or equal to 1",
        ));
    }
    if q.limit > 30 {
        return Err(crate::error::AppError::unprocessable(
            "limit: Input should be less than or equal to 30",
        ));
    }
    if q.sort_by != "total_profit" && q.sort_by != "avg_profit_pct" {
        return Err(crate::error::AppError::unprocessable(
            "sort_by: String should match pattern '^(total_profit|avg_profit_pct)$'",
        ));
    }
    let sql = format!(
        "SELECT holder_name, COUNT(*) AS holding_count, \
         SUM(CASE WHEN profit_rate > 0 THEN 1 ELSE 0 END) AS win_count, \
         SUM(CASE WHEN profit_rate <= 0 THEN 1 ELSE 0 END) AS loss_count, \
         AVG(profit_rate) * 100 AS avg_profit_pct, \
         SUM(hold_amount * 10000 * est_cost) AS total_cost, \
         SUM(hold_amount * 10000 * curr_price) AS total_val, \
         SUM(hold_amount * 10000 * (curr_price - est_cost)) AS total_profit \
         FROM nt_positions_analysis WHERE is_latest = 1 AND est_cost > 0 AND curr_price > 0 \
         GROUP BY holder_name HAVING SUM(hold_amount * 10000 * est_cost) > 0 \
         ORDER BY {} DESC LIMIT ?",
        q.sort_by
    );
    let rows = db::fetch_all(&state.db, &sql, &[DbVal::Int(q.limit)])
        .await
        .unwrap_or_default();
    Ok(success(json!({"ranks": rows})))
}

#[derive(Debug, serde::Deserialize, Default)]
struct OverviewQuery {
    #[serde(default)]
    group: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    confidence: String,
    #[serde(default)]
    holder: String,
}

fn split_csv(raw: &str) -> Option<Vec<String>> {
    if raw.is_empty() {
        return None;
    }
    let list: Vec<String> = raw
        .split(',')
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect();
    if list.is_empty() {
        None
    } else {
        Some(list)
    }
}

fn round_to(x: f64, digits: i32) -> f64 {
    engine::py_round(x, digits)
}

fn empty_overview() -> Value {
    json!({
        "total_holdings": 0, "profit_count": 0, "loss_count": 0,
        "avg_profit_rate": 0.0, "position_yield": 0.0,
        "total_profit_yi": 0.0, "total_position_yi": 0.0,
        "total_cost_yi": 0.0, "update_time": "未知",
    })
}

async fn overview(
    State(state): State<AppState>,
    crate::extract::ApiQuery(q): crate::extract::ApiQuery<OverviewQuery>,
) -> AppResult<Json<Value>> {
    let status_list = split_csv(&q.status);
    let conf_list = split_csv(&q.confidence);
    let mut sql = String::from(
        "SELECT COUNT(*) AS total_holdings, \
         SUM(CASE WHEN profit_rate > 0 THEN 1 ELSE 0 END) AS profit_count, \
         SUM(CASE WHEN profit_rate <= 0 THEN 1 ELSE 0 END) AS loss_count, \
         AVG(profit_rate) AS avg_profit_rate, \
         SUM(hold_amount * 10000 * est_cost) AS total_cost, \
         SUM(hold_amount * 10000 * curr_price) AS total_position_val \
         FROM nt_positions_analysis WHERE is_latest = 1",
    );
    let mut binds: Vec<DbVal> = Vec::new();
    if !q.holder.is_empty() {
        sql.push_str(" AND holder_name = ?");
        binds.push(DbVal::text(&q.holder));
    } else if !q.group.is_empty() && q.group != "(全部)" {
        if let Some((_, patterns)) = TAG_GROUPS.iter().find(|(g, _)| *g == q.group) {
            if !patterns.is_empty() {
                let parts: Vec<&str> = patterns.iter().map(|_| "holder_name LIKE ?").collect();
                sql.push_str(&format!(" AND ({})", parts.join(" OR ")));
                for pat in patterns.iter() {
                    binds.push(DbVal::Text(format!("%{}%", pat.replace('*', ""))));
                }
            }
        }
    }
    if let Some(list) = &status_list {
        sql.push_str(&format!(
            " AND status IN ({})",
            vec!["?"; list.len()].join(",")
        ));
        for x in list {
            binds.push(DbVal::text(x));
        }
    }
    if let Some(list) = &conf_list {
        sql.push_str(&format!(
            " AND confidence IN ({})",
            vec!["?"; list.len()].join(",")
        ));
        for x in list {
            binds.push(DbVal::text(x));
        }
    }
    let row = match db::fetch_one(&state.db, &sql, &binds).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(
                "overview 查询失败: {}",
                e.message().chars().take(100).collect::<String>()
            );
            return Ok(success(empty_overview()));
        }
    };
    let Some(row) = row else {
        return Ok(success(empty_overview()));
    };
    let n = |k: &str| row.get(k).and_then(Value::as_i64).unwrap_or(0);
    let f = |k: &str| row.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let total_cost = f("total_cost");
    let total_val = f("total_position_val");
    let float_pnl = total_val - total_cost;
    let position_yield = if total_cost > 0.0 {
        float_pnl / total_cost * 100.0
    } else {
        0.0
    };
    Ok(success(json!({
        "total_holdings": n("total_holdings"),
        "profit_count": n("profit_count"),
        "loss_count": n("loss_count"),
        "avg_profit_rate": round_to(f("avg_profit_rate") * 100.0, 2),
        "position_yield": round_to(position_yield, 2),
        "total_profit_yi": round_to(float_pnl / 1e8, 2),
        "total_position_yi": round_to(total_val / 1e8, 2),
        "total_cost_yi": round_to(total_cost / 1e8, 2),
        "update_time": crate::time::now_cn().format("%m月%d日 %H:%M").to_string(),
    })))
}

async fn groups(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let mut result: Vec<Value> = Vec::new();
    for (group, patterns) in TAG_GROUPS {
        let mut conditions: Vec<String> = Vec::new();
        let mut binds: Vec<DbVal> = Vec::new();
        for pat in patterns.iter() {
            conditions.push("holder_name LIKE ?".to_string());
            binds.push(DbVal::Text(format!("%{}%", pat.replace('*', ""))));
        }
        let where_any = if conditions.is_empty() {
            "0".to_string()
        } else {
            conditions.join(" OR ")
        };
        let count = db::count(
            &state.db,
            &format!(
                "SELECT COUNT(*) FROM nt_positions_analysis WHERE is_latest=1 AND ({where_any})"
            ),
            &binds,
        )
        .await
        .unwrap_or(0);
        result.push(json!({"name": group, "count": count, "patterns": patterns}));
    }
    let total = db::count(
        &state.db,
        "SELECT COUNT(*) FROM nt_positions_analysis WHERE is_latest=1",
        &[],
    )
    .await
    .unwrap_or(0);
    result.insert(0, json!({"name": "(全部)", "count": total, "patterns": []}));
    Ok(success(json!({"groups": result})))
}

async fn statuses(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT DISTINCT status FROM nt_positions_analysis WHERE is_latest=1 ORDER BY status",
        &[],
    )
    .await
    .unwrap_or_default();
    let list: Vec<Value> = rows
        .into_iter()
        .filter_map(|r| r.get("status").cloned())
        .collect();
    Ok(success(json!({"statuses": list})))
}

fn confidence_fallback() -> Vec<Value> {
    ["A", "B", "C", "D"]
        .iter()
        .map(|l| json!({"level": l, "count": 0}))
        .collect()
}

async fn confidence_levels(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT confidence, COUNT(*) AS cnt FROM nt_positions_analysis WHERE is_latest = 1 \
         GROUP BY confidence \
         ORDER BY CASE confidence WHEN 'A' THEN 1 WHEN 'B' THEN 2 WHEN 'C' THEN 3 WHEN 'D' THEN 4 END",
        &[],
    )
    .await
    .unwrap_or_default();
    // 保持源的插入顺序：先 SQL 返回的顺序，再按 A~D 补缺失（setdefault 追加）
    let mut ordered: Vec<(String, i64)> = Vec::new();
    for r in rows {
        let k = r
            .get("confidence")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let n = r.get("cnt").and_then(Value::as_i64).unwrap_or(0);
        ordered.push((k, n));
    }
    for lv in ["A", "B", "C", "D"] {
        if !ordered.iter().any(|(k, _)| k == lv) {
            ordered.push((lv.to_string(), 0));
        }
    }
    let levels: Vec<Value> = ordered
        .into_iter()
        .map(|(k, v)| json!({"level": k, "count": v}))
        .collect();
    Ok(success(
        json!({"levels": if levels.is_empty() { confidence_fallback() } else { levels }}),
    ))
}

async fn latest_date(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let d = db::fetch_scalar_str(
        &state.db,
        "SELECT MAX(update_time) FROM nt_positions_analysis",
        &[],
    )
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    Ok(success(json!({"date": d})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_groups_match_source() {
        assert_eq!(TAG_GROUPS.len(), 4);
        assert_eq!(TAG_GROUPS[0].0, "👑 国家队核心");
        assert_eq!(TAG_GROUPS[1].1, &["全国社保基金*"]);
    }
}
