//! 全网热榜接口：三平台实时榜单 + 快照回溯 + 名次演化；并承载指数行情与市场情绪指数。
pub mod heat;
pub mod indices;
pub mod rank;
pub mod sentiment;
pub mod store;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::extract::ApiQuery;
use crate::modules::common::cached_ok;
use crate::state::AppState;

use self::rank::{source_label, SOURCES};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/hot-rank/live", get(live))
        .route("/api/hot-rank/capture", post(capture))
        .route("/api/hot-rank/intraday", get(intraday))
        .route("/api/hot-rank/snapshots", get(snapshots))
        .route("/api/hot-rank/history", get(history))
        .route("/api/hot-rank/trend", get(trend))
        .route("/api/hot-rank/evolution", get(evolution))
        .merge(heat::router())
        .merge(indices::router())
        .merge(sentiment::router())
}

const NAME_TTL_SECS: u64 = 300;

type NameCache = Mutex<(Option<Instant>, Arc<HashMap<String, String>>)>;

fn name_cache() -> &'static NameCache {
    static C: OnceLock<NameCache> = OnceLock::new();
    C.get_or_init(|| Mutex::new((None, Arc::new(HashMap::new()))))
}

async fn name_map(state: &AppState) -> Arc<HashMap<String, String>> {
    {
        let guard = name_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ts) = guard.0 {
            if ts.elapsed().as_secs() < NAME_TTL_SECS {
                return guard.1.clone();
            }
        }
    }
    let map: HashMap<String, String> = crate::store::get_stock_list(&state.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|x| {
            let code = x.get("code").and_then(Value::as_str)?.to_string();
            let name = x
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Some((code, name))
        })
        .collect();
    let arc = Arc::new(map);
    let mut guard = name_cache().lock().unwrap_or_else(|e| e.into_inner());
    *guard = (Some(Instant::now()), arc.clone());
    arc
}

fn stock_name(cache: &HashMap<String, String>, code: &str) -> String {
    cache.get(code).cloned().unwrap_or_default()
}

fn by_source_map(rows: &[RowMap]) -> HashMap<String, Vec<RowMap>> {
    let mut by: HashMap<String, Vec<RowMap>> = HashMap::new();
    for r in rows {
        let src = r
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        by.entry(src).or_default().push(r.clone());
    }
    by
}

fn prev_rank_by_source(prev_rows: &[RowMap]) -> HashMap<String, HashMap<String, i64>> {
    let mut by: HashMap<String, HashMap<String, i64>> = HashMap::new();
    for r in prev_rows {
        let Some(src) = r.get("source").and_then(Value::as_str) else {
            continue;
        };
        let Some(code) = r.get("code").and_then(Value::as_str) else {
            continue;
        };
        let Some(rank) = r.get("rank").and_then(Value::as_i64) else {
            continue;
        };
        by.entry(src.to_string())
            .or_default()
            .insert(code.to_string(), rank);
    }
    by
}

#[cfg(test)]
fn prev_rank_map(prev_rows: &[RowMap], source: &str) -> HashMap<String, i64> {
    prev_rank_by_source(prev_rows)
        .remove(source)
        .unwrap_or_default()
}

fn decorate_iter<'a, I>(
    rows: I,
    prev: &HashMap<String, i64>,
    names: &HashMap<String, String>,
) -> Vec<Value>
where
    I: IntoIterator<Item = &'a RowMap>,
{
    rows.into_iter()
        .map(|r| {
            let code = r.get("code").and_then(Value::as_str).unwrap_or("");
            let prev_rank = prev.get(code).copied();
            let cur = r.get("rank").and_then(Value::as_i64);
            let name = r
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| stock_name(names, code));
            json!({
                "rank": cur,
                "code": code,
                "name": name,
                "rate": r.get("rate").cloned().unwrap_or(Value::Null),
                "price": r.get("price").cloned().unwrap_or(Value::Null),
                "pct": r.get("pct").cloned().unwrap_or(Value::Null),
                "rank_chg": r.get("rank_chg").cloned().unwrap_or(Value::Null),
                "prev_rank": prev_rank,
                "rank_delta": match (cur, prev_rank) { (Some(c), Some(p)) => Some(c - p), _ => None },
            })
        })
        .collect()
}

fn decorate(
    rows: &[RowMap],
    prev: &HashMap<String, i64>,
    names: &HashMap<String, String>,
) -> Vec<Value> {
    decorate_iter(rows.iter(), prev, names)
}

#[derive(Debug, Deserialize)]
struct LimitQuery {
    #[serde(default = "limit_12")]
    limit: i64,
}
fn limit_12() -> i64 {
    12
}

#[derive(Debug, Deserialize)]
struct CodeQuery {
    #[serde(default)]
    code: String,
}

#[derive(Debug, Deserialize)]
struct TsQuery {
    #[serde(default)]
    ts: String,
}

#[derive(Debug, Deserialize)]
struct TrendQuery {
    #[serde(default)]
    code: String,
    #[serde(default)]
    source: String,
    #[serde(default = "days_7")]
    days: i64,
}
fn days_7() -> i64 {
    7
}

#[derive(Debug, Deserialize)]
struct EvolutionQuery {
    #[serde(default = "ths_default")]
    source: String,
    #[serde(default = "hours_24")]
    hours: i64,
}
fn ths_default() -> String {
    "ths".into()
}
fn hours_24() -> i64 {
    24
}

fn check_limit(limit: i64) -> Result<i64, AppError> {
    if limit < 1 {
        return Err(AppError::unprocessable(
            "limit: Input should be greater than or equal to 1",
        ));
    }
    if limit > 50 {
        return Err(AppError::unprocessable(
            "limit: Input should be less than or equal to 50",
        ));
    }
    Ok(limit)
}

async fn live(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<LimitQuery>,
) -> AppResult<Json<Value>> {
    let limit = check_limit(q.limit)?;
    cached_ok(
        &state,
        "api:hot_rank",
        "live",
        json!({"limit": limit}),
        60,
        || async { Ok(build_live(&state, limit).await) },
    )
    .await
}

async fn build_live(state: &AppState, limit: i64) -> Value {
    let ts = rank::snapshot_ts();
    let cached_snap = store::get_snapshot(state, &ts).await.unwrap_or_default();
    let prev_ts = store::prev_ts(state, &ts).await.unwrap_or(None);
    let time = crate::time::now_cn().format("%Y-%m-%d %H:%M").to_string();
    let names = name_map(state).await;
    let prev_by = match &prev_ts {
        Some(pt) => {
            prev_rank_by_source(&store::range(state, pt, pt, None).await.unwrap_or_default())
        }
        None => HashMap::new(),
    };
    let empty_map: HashMap<String, i64> = HashMap::new();
    let mut sources: Vec<Value> = Vec::new();
    if !cached_snap.is_empty() {
        let by = by_source_map(&cached_snap);
        for src in SOURCES {
            let prev_map = prev_by.get(src).unwrap_or(&empty_map);
            let mut rr = by.get(src).cloned().unwrap_or_default();
            rr.sort_by_key(|x| x.get("rank").and_then(Value::as_i64).unwrap_or(999));
            sources.push(json!({
                "source": src, "label": source_label(src),
                "rows": decorate(&rr, prev_map, names.as_ref()), "from_db": true,
            }));
        }
        return json!({"ts": ts, "prev_ts": prev_ts, "time": time, "sources": sources});
    }
    let fetched = rank::fetch_all(state, limit).await;
    for src in SOURCES {
        let prev_map = prev_by.get(src).unwrap_or(&empty_map);
        let rows: Vec<RowMap> = fetched
            .get(src)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_object().cloned())
            .collect();
        sources.push(json!({
            "source": src, "label": source_label(src),
            "rows": decorate(&rows, prev_map, names.as_ref()), "from_db": false,
        }));
    }
    json!({"ts": ts, "prev_ts": prev_ts, "time": time, "sources": sources})
}

async fn capture(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<LimitQuery>,
) -> AppResult<Json<Value>> {
    let limit = check_limit(q.limit)?;
    let out = rank::capture_snapshot(&state, limit).await;
    Ok(crate::response::success(out))
}

async fn intraday(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<CodeQuery>,
) -> AppResult<Json<Value>> {
    let code = q.code.clone();
    cached_ok(
        &state,
        "api:hot_rank",
        "intraday",
        json!({"code": code}),
        60,
        || async {
            if code.is_empty() {
                return Err(AppError::bad_request("需要 code 参数"));
            }
            if crate::codes::is_bj_code(&code) {
                return Err(AppError::bad_request(crate::codes::BJ_REJECT));
            }
            let tr = crate::modules::common::fetch_intraday_trend(&state.http, &code)
                .await
                .map_err(|e| AppError::bad_gateway(format!("分时拉取失败: {e}")))?;
            Ok(tr)
        },
    )
    .await
}

async fn snapshots(State(state): State<AppState>) -> AppResult<Response> {
    let times = store::snapshot_times(&state).await?;
    let key = format!(
        "api:hot_rank/snapshots:{}:{}:{}",
        times.len(),
        times.first().cloned().unwrap_or_default(),
        times.last().cloned().unwrap_or_default()
    );
    let bytes = state
        .cache
        .local_bytes(&key, 5, || async {
            let v = json!({"code": 0, "message": "ok", "data": {"times": times}});
            let raw = serde_json::to_vec(&v).map_err(|e| AppError::Other(e.to_string()))?;
            Ok(bytes::Bytes::from(raw))
        })
        .await?;
    Ok(Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::empty())))
}

async fn history(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<TsQuery>,
) -> AppResult<Response> {
    let times = store::snapshot_times(&state).await?;
    if times.is_empty() {
        return Err(AppError::not_found("暂无热榜快照，请先抓取"));
    }
    let t = if q.ts.is_empty() {
        times[0].clone()
    } else {
        q.ts
    };
    if !times.contains(&t) {
        return Err(AppError::not_found(format!("无 {t} 时段的快照")));
    }
    let prev_ts = store::prev_ts(&state, &t).await?;
    let sig = crate::db::fetch_one(
        &state.db,
        "SELECT COUNT(*) AS n, COALESCE(SUM(rank), 0) AS s FROM hot_rank_snapshot WHERE snap_ts = ?",
        &[crate::db::DbVal::text(&t)],
    )
    .await
    .ok()
    .flatten();
    let sig_text = sig
        .as_ref()
        .map(|r| {
            r.values()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(":")
        })
        .unwrap_or_default();
    let key = format!(
        "api:hot_rank/history:{t}:{}:{sig_text}",
        prev_ts.clone().unwrap_or_default()
    );
    let t_for_key = t.clone();
    let bytes = state
        .cache
        .local_bytes(&key, 10, || async {
            let rows = store::get_snapshot(&state, &t_for_key).await?;
            let names = name_map(&state).await;
            let prev_by = match &prev_ts {
                Some(pt) => prev_rank_by_source(&store::range(&state, pt, pt, None).await?),
                None => HashMap::new(),
            };
            let empty_map: HashMap<String, i64> = HashMap::new();
            let mut sources: Vec<Value> = Vec::new();
            for src in SOURCES {
                let prev_map = prev_by.get(src).unwrap_or(&empty_map);
                let mut rr: Vec<&RowMap> = rows
                    .iter()
                    .filter(|r| r.get("source").and_then(Value::as_str) == Some(src))
                    .collect();
                rr.sort_by_key(|x| x.get("rank").and_then(Value::as_i64).unwrap_or(999));
                sources.push(json!({
                    "source": src, "label": source_label(src),
                    "rows": decorate_iter(rr, prev_map, names.as_ref()), "from_db": true,
                }));
            }
            let time = chrono::NaiveDateTime::parse_from_str(&t_for_key, "%Y%m%d%H%M")
                .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or(t_for_key.clone());
            let v = json!({
                "code": 0, "message": "ok",
                "data": {"ts": t_for_key, "prev_ts": prev_ts, "time": time, "sources": sources},
            });
            let raw = serde_json::to_vec(&v).map_err(|e| AppError::Other(e.to_string()))?;
            Ok(bytes::Bytes::from(raw))
        })
        .await?;
    Ok(Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::empty())))
}

async fn trend(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<TrendQuery>,
) -> AppResult<Json<Value>> {
    if q.code.is_empty() {
        return Err(AppError::bad_request("需要 code 参数"));
    }
    if crate::codes::is_bj_code(&q.code) {
        return Err(AppError::bad_request(crate::codes::BJ_REJECT));
    }
    if !q.source.is_empty() && !SOURCES.contains(&q.source.as_str()) {
        return Err(AppError::bad_request("source 必须为 ths|dfcf|tgb"));
    }
    if q.days < 1 {
        return Err(AppError::unprocessable(
            "days: Input should be greater than or equal to 1",
        ));
    }
    if q.days > 30 {
        return Err(AppError::unprocessable(
            "days: Input should be less than or equal to 30",
        ));
    }
    let now = crate::time::now_cn();
    let end_ts = rank::snapshot_ts();
    let start_ts = (now - chrono::Duration::days(q.days))
        .format("%Y%m%d%H00")
        .to_string();
    let rows = store::trend(&state, &q.code, &q.source, &start_ts, &end_ts).await?;
    let mut times: Vec<String> = rows
        .iter()
        .filter_map(|r| r.get("snap_ts").and_then(Value::as_str).map(str::to_string))
        .collect();
    times.sort();
    times.dedup();
    let points: Vec<Value> = rows
        .iter()
        .map(|r| {
            let ts = r.get("snap_ts").and_then(Value::as_str).unwrap_or("");
            let time = chrono::NaiveDateTime::parse_from_str(ts, "%Y%m%d%H%M")
                .map(|d| d.format("%m-%d %H:%M").to_string())
                .unwrap_or_default();
            json!({
                "ts": ts, "time": time,
                "rank": r.get("rank").cloned().unwrap_or(Value::Null),
                "rate": r.get("rate").cloned().unwrap_or(Value::Null),
                "pct": r.get("pct").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    Ok(crate::response::success(json!({
        "code": q.code, "source": q.source, "points": points, "times": times,
    })))
}

async fn evolution(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<EvolutionQuery>,
) -> AppResult<Json<Value>> {
    if !SOURCES.contains(&q.source.as_str()) {
        return Err(AppError::bad_request("source 必须为 ths|dfcf|tgb"));
    }
    if q.hours < 2 {
        return Err(AppError::unprocessable(
            "hours: Input should be greater than or equal to 2",
        ));
    }
    if q.hours > 240 {
        return Err(AppError::unprocessable(
            "hours: Input should be less than or equal to 240",
        ));
    }
    let times = store::snapshot_times(&state).await?;
    if times.is_empty() {
        return Err(AppError::not_found("暂无热榜快照，请先抓取"));
    }
    let window: Vec<String> = times.iter().take(q.hours as usize).cloned().collect();
    let start_ts = window.last().cloned().unwrap_or_default();
    let end_ts = window.first().cloned().unwrap_or_default();
    let rows = store::range(&state, &start_ts, &end_ts, Some(&q.source)).await?;

    let mut per_code: HashMap<String, HashMap<String, Value>> = HashMap::new();
    for r in rows {
        let code = r
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ts = r
            .get("snap_ts")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        per_code.entry(code).or_default().insert(
            ts,
            json!({
                "rank": r.get("rank").cloned().unwrap_or(Value::Null),
                "rate": r.get("rate").cloned().unwrap_or(Value::Null),
                "pct": r.get("pct").cloned().unwrap_or(Value::Null),
            }),
        );
    }
    let first = window.first().cloned().unwrap_or_default();
    let mut ordered: Vec<(String, HashMap<String, Value>)> = per_code.into_iter().collect();
    ordered.sort_by(|a, b| {
        let ra =
            a.1.get(&first)
                .and_then(|v| v.get("rank"))
                .and_then(Value::as_i64)
                .unwrap_or(999);
        let rb =
            b.1.get(&first)
                .and_then(|v| v.get("rank"))
                .and_then(Value::as_i64)
                .unwrap_or(999);
        (ra, &a.0).cmp(&(rb, &b.0))
    });
    ordered.truncate(60);
    let names = name_map(&state).await;
    let stocks: Vec<Value> = ordered
        .into_iter()
        .map(|(code, cell)| {
            let series: Vec<Value> = window
                .iter()
                .map(|t| {
                    let pt = cell.get(t);
                    json!({
                        "ts": t,
                        "rank": pt.and_then(|p| p.get("rank")).cloned().unwrap_or(Value::Null),
                        "rate": pt.and_then(|p| p.get("rate")).cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            json!({"code": code, "name": stock_name(names.as_ref(), &code), "series": series})
        })
        .collect();
    Ok(crate::response::success(json!({
        "source": q.source,
        "label": source_label(&q.source),
        "times": window,
        "stocks": stocks,
    })))
}

#[allow(dead_code)]
fn as_map(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pairs: &[(&str, Value)]) -> RowMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn prev_rank_map_filters_by_source() {
        let prev = vec![
            row(&[
                ("source", json!("ths")),
                ("code", json!("600000")),
                ("rank", json!(3)),
            ]),
            row(&[
                ("source", json!("dfcf")),
                ("code", json!("600000")),
                ("rank", json!(9)),
            ]),
        ];
        let m = prev_rank_map(&prev, "ths");
        assert_eq!(m.get("600000"), Some(&3));
        assert!(prev_rank_map(&prev, "tgb").is_empty());
    }

    #[test]
    fn decorate_computes_rank_delta() {
        let rows = vec![row(&[("code", json!("600000")), ("rank", json!(2))])];
        let prev: HashMap<String, i64> = [("600000".to_string(), 5)].into_iter().collect();
        let names: HashMap<String, String> = [("600000".to_string(), "浦发银行".to_string())]
            .into_iter()
            .collect();
        let out = decorate(&rows, &prev, &names);
        assert_eq!(out[0]["rank_delta"], -3);
        assert_eq!(out[0]["prev_rank"], 5);
        assert_eq!(out[0]["name"], "浦发银行");
    }
}
