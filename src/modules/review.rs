//! 复盘接口与复盘引擎（对齐 `app/routers/review.py`、`app/review/engine.py`）。
use std::collections::{BTreeMap, HashMap};

use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use chrono::Duration;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::error::AppError;
use crate::extract::ApiQuery;
use crate::modules::common::cached_ok;
use crate::response::success;
use crate::state::AppState;
use crate::store;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/review/dates", get(dates))
        .route("/api/review/overview", get(overview))
        .route("/api/review/emotion", get(emotion))
        .route("/api/review/ladder", get(ladder))
        .route("/api/review/sector", get(sector))
}

fn is_st(x: &Map<String, Value>) -> bool {
    x.get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_uppercase()
        .contains("ST")
}

fn fnum(v: Option<&Value>) -> Option<f64> {
    v.and_then(|v| v.as_f64())
}

fn round1(v: f64) -> f64 {
    crate::modules::common::py_round(v, 1)
}

async fn latest(state: &AppState) -> Result<String, AppError> {
    let dates = store::trading_dates(&state.db).await?;
    dates
        .last()
        .cloned()
        .ok_or_else(|| AppError::bad_request("暂无数据，请先在『数据』页抓取"))
}

fn recent_window(dates: &[String], day_span: i64) -> (String, String) {
    let latest = dates.last().cloned().unwrap_or_default();
    let cutoff = crate::time::parse_ymd(&latest)
        .map(|d| crate::time::fmt_ymd(&(d - Duration::days(day_span))))
        .unwrap_or_else(|| latest.clone());
    let early = dates
        .iter()
        .filter(|d| d.as_str() >= cutoff.as_str())
        .min()
        .cloned()
        .unwrap_or_else(|| latest.clone());
    (latest, early)
}

/// 单日复盘总览（返回原 dict 结构）
pub async fn daily_overview(state: &AppState, d: &str) -> Result<Value, AppError> {
    let dates = store::trading_dates(&state.db).await?;
    let prev = dates.iter().rfind(|x| x.as_str() < d).cloned();
    let (lu_raw, prev_lu, br, dt, amt_map) = if let Some(p) = &prev {
        let (lu, br, dt, am) = tokio::try_join!(
            store::get_pool(&state.db, "limit_up", p, d),
            store::get_pool(&state.db, "break", d, d),
            store::get_pool(&state.db, "limit_down", d, d),
            store::get_market_amount(&state.db, p, d)
        )?;
        let mut cur_lu = Vec::new();
        let mut prev_rows = Vec::new();
        for r in lu {
            match r.get("date").and_then(Value::as_str) {
                Some(dt) if dt == d => cur_lu.push(r),
                Some(dt) if dt == p.as_str() => prev_rows.push(r),
                _ => {}
            }
        }
        (cur_lu, prev_rows, br, dt, am)
    } else {
        let (lu, br, dt, am) = tokio::try_join!(
            store::get_pool(&state.db, "limit_up", d, d),
            store::get_pool(&state.db, "break", d, d),
            store::get_pool(&state.db, "limit_down", d, d),
            store::get_market_amount(&state.db, d, d)
        )?;
        (lu, Vec::new(), br, dt, am)
    };

    let real_lu: Vec<Map<String, Value>> = lu_raw.into_iter().filter(|x| !is_st(x)).collect();
    let real_br: Vec<Map<String, Value>> = br.into_iter().filter(|x| !is_st(x)).collect();
    let real_dt: Vec<Map<String, Value>> = dt.into_iter().filter(|x| !is_st(x)).collect();

    let mut tiers: BTreeMap<i64, i64> = BTreeMap::new();
    for x in &real_lu {
        let c = x
            .get("consecutive")
            .and_then(Value::as_i64)
            .filter(|v| *v != 0)
            .unwrap_or(1);
        *tiers.entry(c.min(6)).or_insert(0) += 1;
    }
    let max_height = real_lu
        .iter()
        .map(|x| {
            x.get("consecutive")
                .and_then(Value::as_i64)
                .filter(|v| *v != 0)
                .unwrap_or(1)
        })
        .max()
        .unwrap_or(0);
    let zt_count = real_lu.len() as i64;
    let zb_count = real_br.len() as i64;
    let dt_count = real_dt.len() as i64;
    let total_attempt = zt_count + zb_count;
    let seal_rate = if total_attempt > 0 {
        round1(zt_count as f64 / total_attempt as f64 * 100.0)
    } else {
        0.0
    };
    let break_rate = if total_attempt > 0 {
        round1(zb_count as f64 / total_attempt as f64 * 100.0)
    } else {
        0.0
    };

    let mut promotion: Option<f64> = None;
    if prev.is_some() {
        let prev_consec: Vec<Map<String, Value>> = prev_lu
            .into_iter()
            .filter(|x| !is_st(x) && x.get("consecutive").and_then(Value::as_i64).unwrap_or(0) >= 2)
            .collect();
        if !prev_consec.is_empty() {
            let today_codes: std::collections::HashSet<String> = real_lu
                .iter()
                .filter_map(|x| x.get("code").and_then(Value::as_str).map(str::to_string))
                .collect();
            let succ = prev_consec
                .iter()
                .filter(|x| {
                    x.get("code")
                        .and_then(Value::as_str)
                        .map(|c| today_codes.contains(c))
                        .unwrap_or(false)
                })
                .count();
            promotion = Some(round1(succ as f64 / prev_consec.len() as f64 * 100.0));
        }
    }

    let amt = amt_map.get(d).and_then(|r| fnum(r.get("total_amount")));
    let prev_amt = if let Some(p) = &prev {
        amt_map.get(p).and_then(|r| fnum(r.get("total_amount")))
    } else {
        None
    };
    let amount_chg = match (amt, prev_amt) {
        (Some(a), Some(b)) => Some(round1(a - b)),
        _ => None,
    };

    // Counter 语义：按行业首次出现顺序保留插入序，most_common(15) 并列时顺序稳定
    let mut industries: Vec<(String, i64)> = Vec::new();
    for x in &real_lu {
        let k = x
            .get("industry")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("其他")
            .to_string();
        if let Some(e) = industries.iter_mut().find(|(n, _)| *n == k) {
            e.1 += 1;
        } else {
            industries.push((k, 1));
        }
    }
    // Python sorted(..., key=-count) 为稳定排序：并列保持插入顺序
    industries.sort_by_key(|x| std::cmp::Reverse(x.1));
    industries.truncate(15);

    let tiers_json: Vec<Value> = tiers
        .iter()
        .rev()
        .map(|(h, c)| json!({"height": if *h < 6 { format!("{h}板") } else { "6板+".to_string() }, "count": c}))
        .collect();

    Ok(json!({
        "date": d,
        "zt_count": zt_count,
        "zb_count": zb_count,
        "dt_count": dt_count,
        "max_height": max_height,
        "seal_rate": seal_rate,
        "break_rate": break_rate,
        "promotion_rate": promotion,
        "amount": amt,
        "amount_chg": amount_chg,
        "tiers": tiers_json,
        "industries": industries.iter().map(|(k, v)| json!({"name": k, "count": v})).collect::<Vec<_>>(),
        "limit_up": real_lu,
        "break_pool": real_br,
        "limit_down": real_dt,
    }))
}

pub async fn emotion_series(
    state: &AppState,
    start: &str,
    end: &str,
) -> Result<Vec<Value>, AppError> {
    let dates: Vec<String> = store::trading_dates(&state.db)
        .await?
        .into_iter()
        .filter(|x| x.as_str() >= start && x.as_str() <= end)
        .collect();
    let amt = store::get_market_amount(&state.db, start, end).await?;
    let mut out = Vec::new();
    let mut prev_amount: Option<f64> = None;
    for d in dates {
        let ov = daily_overview(state, &d).await?;
        let amount = amt.get(&d).and_then(|r| fnum(r.get("total_amount")));
        let amount_chg = match (amount, prev_amount) {
            (Some(a), Some(b)) => Some(round1(a - b)),
            _ => None,
        };
        out.push(json!({
            "date": d,
            "zt": ov.get("zt_count").cloned().unwrap_or(json!(0)),
            "zb": ov.get("zb_count").cloned().unwrap_or(json!(0)),
            "dt": ov.get("dt_count").cloned().unwrap_or(json!(0)),
            "seal_rate": ov.get("seal_rate").cloned().unwrap_or(json!(0.0)),
            "break_rate": ov.get("break_rate").cloned().unwrap_or(json!(0.0)),
            "max_height": ov.get("max_height").cloned().unwrap_or(json!(0)),
            "promotion": ov.get("promotion_rate").cloned().unwrap_or(Value::Null),
            "amount": amount,
            "amount_chg": amount_chg,
        }));
        if amount.is_some() {
            prev_amount = amount;
        }
    }
    Ok(out)
}

pub async fn ladder_data(state: &AppState, d: &str) -> Result<Value, AppError> {
    let lu = store::get_pool(&state.db, "limit_up", d, d).await?;
    let lu: Vec<Map<String, Value>> = lu.into_iter().filter(|x| !is_st(x)).collect();
    let mut groups: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
    for x in lu {
        let h = x
            .get("consecutive")
            .and_then(Value::as_i64)
            .filter(|v| *v != 0)
            .unwrap_or(1);
        groups.entry(h).or_default().push(json!({
            "code": x.get("code").cloned().unwrap_or(Value::Null),
            "name": x.get("name").cloned().unwrap_or(Value::Null),
            "industry": x.get("industry").cloned().unwrap_or(Value::Null),
            "first_seal": x.get("first_seal").cloned().unwrap_or(Value::Null),
            "break_count": x.get("break_count").cloned().unwrap_or(Value::Null),
            "turnover": x.get("turnover").cloned().unwrap_or(Value::Null),
            "amount": x.get("amount").cloned().unwrap_or(Value::Null),
        }));
    }
    let levels: Vec<Value> = groups
        .iter()
        .rev()
        .map(|(h, stocks)| json!({"height": h, "stocks": stocks, "count": stocks.len()}))
        .collect();
    Ok(json!({"date": d, "levels": levels}))
}

pub async fn sector_board(
    state: &AppState,
    d: Option<&str>,
    start: Option<&str>,
    end: Option<&str>,
) -> Result<Value, AppError> {
    let (start, end) = if let Some(d) = d.filter(|s| !s.is_empty()) {
        (d.to_string(), d.to_string())
    } else {
        (
            start.unwrap_or("").to_string(),
            end.unwrap_or("").to_string(),
        )
    };
    let dates: Vec<String> = store::trading_dates(&state.db)
        .await?
        .into_iter()
        .filter(|x| x.as_str() >= start.as_str() && x.as_str() <= end.as_str())
        .collect();
    // 保持首次出现顺序（Python dict 插入序 + 稳定排序），并列时按首次出现先后
    let mut agg: Vec<(String, i64, i64)> = Vec::new();
    let mut trend: HashMap<String, Vec<Value>> = HashMap::new();
    for day in &dates {
        let lu = store::get_pool(&state.db, "limit_up", day, day).await?;
        let mut cnt_order: Vec<(String, i64)> = Vec::new();
        for x in lu {
            if is_st(&x) {
                continue;
            }
            let name = x
                .get("industry")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("其他")
                .to_string();
            if let Some(e) = cnt_order.iter_mut().find(|(n, _)| *n == name) {
                e.1 += 1;
            } else {
                cnt_order.push((name, 1));
            }
        }
        for (name, c) in &cnt_order {
            if let Some(e) = agg.iter_mut().find(|(n, _, _)| n == name) {
                e.1 += c;
                e.2 += 1;
            } else {
                agg.push((name.clone(), *c, 1));
            }
            trend
                .entry(name.clone())
                .or_default()
                .push(json!({"date": day, "count": c}));
        }
    }
    let mut ranking: Vec<(String, i64, i64)> = agg;
    ranking.sort_by_key(|x| std::cmp::Reverse(x.1));
    let top: Vec<Value> = ranking
        .iter()
        .map(|(n, t, d)| json!({"name": n, "total": t, "days": d}))
        .collect();
    let mut top_trend = Map::new();
    for (name, _, _) in ranking.iter().take(6) {
        top_trend.insert(
            name.clone(),
            Value::Array(trend.get(name).cloned().unwrap_or_default()),
        );
    }
    Ok(json!({"start": start, "end": end, "ranking": top, "top_trend": top_trend}))
}

// ---------------------------------------------------------------- handlers
#[derive(Debug, Deserialize, Default)]
struct DateQ {
    #[serde(default)]
    date: String,
}
#[derive(Debug, Deserialize, Default)]
struct StartEndQ {
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
}
#[derive(Debug, Deserialize, Default)]
struct SectorQ {
    #[serde(default)]
    date: String,
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
}

fn json_bytes_response(bytes: bytes::Bytes) -> Response {
    Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

async fn dates(State(state): State<AppState>) -> Result<Response, AppError> {
    let sig = crate::db::fetch_one(
        &state.db,
        "SELECT COUNT(*) AS n, COALESCE(MAX(date), '') AS d FROM limit_up_pool",
        &[],
    )
    .await
    .ok()
    .flatten();
    let n = sig
        .as_ref()
        .and_then(|r| r.get("n"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let md = sig
        .as_ref()
        .and_then(|r| r.get("d"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let key = format!("api:review/dates:{n}:{md}");
    let bytes = state
        .cache
        .local_bytes(&key, 30, || async {
            let env = state
                .cache
                .cached_result("api:review", "dates", json!({}), 180, || async {
                    let dates = store::trading_dates(&state.db).await?;
                    Ok(json!({"code": 0, "message": "ok", "data": {"dates": dates}}))
                })
                .await?;
            let raw = serde_json::to_vec(&env).map_err(|e| AppError::Other(e.to_string()))?;
            Ok(bytes::Bytes::from(raw))
        })
        .await?;
    Ok(json_bytes_response(bytes))
}

async fn overview(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<DateQ>,
) -> Result<Response, AppError> {
    // 缓存 key 与源 @cached 的 kwargs 一致：用原始入参（缺省 ""），不是解析后的日期
    let raw_date = q.date.clone();
    let d = if q.date.is_empty() {
        latest(&state).await?
    } else {
        q.date
    };
    let sig = crate::db::fetch_one(
        &state.db,
        "SELECT (SELECT COUNT(*) FROM limit_up_pool) AS a, \
         (SELECT COUNT(*) FROM break_pool) AS b, \
         (SELECT COUNT(*) FROM limit_down_pool) AS c, \
         (SELECT COUNT(*) FROM market_amount) AS d, \
         (SELECT COALESCE(MAX(date), '') FROM limit_up_pool) AS e, \
         (SELECT COALESCE(MAX(date), '') FROM market_amount) AS f",
        &[],
    )
    .await
    .ok()
    .flatten();
    let sig_text = sig
        .as_ref()
        .map(|r| {
            r.values()
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join(":")
        })
        .unwrap_or_default();
    let key = format!("api:review/overview:{raw_date}:{sig_text}");
    let bytes = state
        .cache
        .local_bytes(&key, 30, || async {
            let env = state
                .cache
                .cached_result(
                    "api:review",
                    "overview",
                    json!({"date": raw_date}),
                    300,
                    || async {
                        let data = daily_overview(&state, &d).await?;
                        Ok(json!({"code": 0, "message": "ok", "data": data}))
                    },
                )
                .await?;
            let raw = serde_json::to_vec(&env).map_err(|e| AppError::Other(e.to_string()))?;
            Ok(bytes::Bytes::from(raw))
        })
        .await?;
    Ok(json_bytes_response(bytes))
}

async fn emotion(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<StartEndQ>,
) -> Result<Json<Value>, AppError> {
    let dates = store::trading_dates(&state.db).await?;
    if dates.is_empty() {
        return Err(AppError::bad_request("暂无数据"));
    }
    let raw_start = q.start.clone();
    let raw_end = q.end.clone();
    let end = if q.end.is_empty() {
        dates[dates.len() - 1].clone()
    } else {
        q.end
    };
    let (_, early) = recent_window(&dates, 45);
    let start = if q.start.is_empty() { early } else { q.start };
    // 缓存 key 用原始入参（对齐源 @cached kwargs）
    let kwargs = json!({"start": raw_start, "end": raw_end});
    cached_ok(&state, "api:review", "emotion", kwargs, 300, || async {
        // 对齐源：区间内每个交易日先 ensure_market_amount（失败忽略）
        for d in dates
            .iter()
            .filter(|x| x.as_str() >= start.as_str() && x.as_str() <= end.as_str())
        {
            let _ = crate::modules::data_admin::fetcher::ensure_market_amount(&state, d).await;
        }
        let series = emotion_series(&state, &start, &end).await?;
        Ok(json!({"series": series}))
    })
    .await
}

async fn ladder(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<DateQ>,
) -> Result<Json<Value>, AppError> {
    let raw_date = q.date.clone();
    let d = if q.date.is_empty() {
        latest(&state).await?
    } else {
        q.date
    };
    cached_ok(
        &state,
        "api:review",
        "ladder",
        json!({"date": raw_date}),
        300,
        || async { ladder_data(&state, &d).await },
    )
    .await
}

async fn sector(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<SectorQ>,
) -> Result<Json<Value>, AppError> {
    let dates = store::trading_dates(&state.db).await?;
    if dates.is_empty() {
        return Err(AppError::bad_request("暂无数据"));
    }
    let data = if !q.date.is_empty() {
        sector_board(&state, Some(&q.date), None, None).await?
    } else {
        let start = if q.start.is_empty() {
            dates[dates.len().saturating_sub(5)].clone()
        } else {
            q.start
        };
        let end = if q.end.is_empty() {
            dates[dates.len() - 1].clone()
        } else {
            q.end
        };
        sector_board(&state, None, Some(&start), Some(&end)).await?
    };
    Ok(success(data))
}
