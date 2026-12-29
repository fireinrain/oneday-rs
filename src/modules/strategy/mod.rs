//! 选股策略模块（对齐 `app/routers/strategy.py`、`app/strategy/*`、`app/picker.py`、
//! `app/backtest/engine.py`、`app/pick_perf.py`）。
pub mod backtest;
pub mod execution;
pub mod factors;
pub mod negative_list;
mod perf;
pub mod pick_perf;
pub mod picker;
pub mod registry;
pub mod repo;
pub mod signals;
pub mod strategies;

pub use pick_perf::pick_perf_daily;
pub use registry::{run_strategy, strategy_label, STRATEGIES};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::error::{AppError, AppResult};
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;
use crate::store;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/strategies", get(strategies))
        .route("/api/pick", post(pick))
        .route("/api/pick/task/{tid}", get(pick_task))
        .route("/api/pick-perf/summary", get(perf::summary))
        .route("/api/pick-perf/reconcile", get(pick_perf_reconcile))
        .route("/api/pick-perf/rows", get(pick_perf_rows))
        .route("/api/pick-perf/signals", get(signals::signals))
        .route("/api/pick-perf/run", post(pick_perf_run))
        .route("/api/pick-perf/task/{tid}", get(pick_perf_task))
        .route("/api/backtest", post(backtest))
        .route("/api/backtest/task/{tid}", get(backtest_task))
        .route("/api/backtest/runs", get(backtest_runs))
        .route("/api/stock/{code}/kline", get(kline))
}

// ---------------------------------------------------------------- DTO 校验辅助
fn default_stock_skill() -> String {
    "stock-skill".to_string()
}
fn default_auction() -> String {
    "auction".to_string()
}
fn default_confirm() -> String {
    "confirm".to_string()
}
fn default_true() -> bool {
    true
}
fn default_60() -> i64 {
    60
}
fn default_1() -> i64 {
    1
}
fn default_5() -> i64 {
    5
}
fn default_12() -> i64 {
    12
}

/// Pydantic v2 bool 的宽松输入：bool / 0/1 / true/false/yes/no/on/off/1/0。
fn de_pydantic_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as DeError;
    let v = Value::deserialize(deserializer)?;
    match &v {
        Value::Bool(b) => Ok(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                match i {
                    0 => Ok(false),
                    1 => Ok(true),
                    _ => Err(D::Error::custom(
                        "Input should be a valid boolean, unable to interpret input",
                    )),
                }
            } else if let Some(f) = n.as_f64() {
                if f == 0.0 {
                    Ok(false)
                } else if f == 1.0 {
                    Ok(true)
                } else {
                    Err(D::Error::custom(
                        "Input should be a valid boolean, unable to interpret input",
                    ))
                }
            } else {
                Err(D::Error::custom(
                    "Input should be a valid boolean, unable to interpret input",
                ))
            }
        }
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" | "y" | "t" => Ok(true),
            "false" | "0" | "no" | "off" | "n" | "f" => Ok(false),
            _ => Err(D::Error::custom(
                "Input should be a valid boolean, unable to interpret input",
            )),
        },
        _ => Err(D::Error::custom(
            "Input should be a valid boolean, unable to interpret input",
        )),
    }
}

/// Pydantic v2 int 的宽松输入：整数 / 整值浮点 / 整数字符串 / bool。
fn de_pydantic_int<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as DeError;
    let v = Value::deserialize(deserializer)?;
    match &v {
        Value::Bool(b) => Ok(if *b { 1 } else { 0 }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 {
                    Ok(f as i64)
                } else {
                    Err(D::Error::custom("Input should be a valid integer"))
                }
            } else {
                Err(D::Error::custom("Input should be a valid integer"))
            }
        }
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| D::Error::custom("Input should be a valid integer")),
        _ => Err(D::Error::custom("Input should be a valid integer")),
    }
}

/// 查询参数布尔解析（FastAPI/Pydantic bool 口径）。
pub(super) fn parse_query_bool(
    raw: Option<&str>,
    default: bool,
    field: &str,
) -> Result<bool, AppError> {
    match raw {
        None => Ok(default),
        Some(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" | "y" | "t" => Ok(true),
            "false" | "0" | "no" | "off" | "n" | "f" => Ok(false),
            _ => Err(AppError::unprocessable(format!(
                "{field}: Input should be a valid boolean, unable to interpret input"
            ))),
        },
    }
}

// ---------------------------------------------------------------- 策略注册表/选股/回测
async fn strategies(State(_state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let m: serde_json::Map<String, Value> = STRATEGIES
        .iter()
        .map(|(k, label, modes)| (k.to_string(), json!({"label": label, "modes": modes})))
        .collect();
    Ok(success(json!({"strategies": m})))
}

#[derive(Debug, Deserialize)]
struct PickRequest {
    #[serde(default = "default_stock_skill")]
    strategy: String,
    date: String,
    #[serde(default = "default_auction")]
    buy_timing: String,
    #[serde(default)]
    params: Map<String, Value>,
    #[serde(default = "default_true", deserialize_with = "de_pydantic_bool")]
    include_avoid: bool,
    #[serde(default = "default_60", deserialize_with = "de_pydantic_int")]
    top_n: i64,
}

async fn pick(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(req): ApiJson<PickRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let st = state.clone();
    let tid = state.tasks.submit(move || async move {
        picker::run_pick(
            &st,
            &req.strategy,
            &req.date,
            &req.buy_timing,
            &req.params,
            req.include_avoid,
            req.top_n,
        )
        .await
    })?;
    Ok(success(json!({"task_id": tid, "status": "running"})))
}

#[derive(Debug, Deserialize)]
struct BacktestRequest {
    #[serde(default = "default_stock_skill")]
    strategy: String,
    start: String,
    end: String,
    #[serde(default)]
    params: repo::OrderedParams,
    #[serde(default = "default_confirm")]
    buy_rule: String,
    #[serde(default = "default_1", deserialize_with = "de_pydantic_int")]
    hold_days: i64,
}

async fn backtest(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(req): ApiJson<BacktestRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let st = state.clone();
    let tid = state.tasks.submit(move || async move {
        let r = backtest::run(
            &st,
            &req.strategy,
            &req.start,
            &req.end,
            &req.params.map,
            &req.buy_rule,
            req.hold_days,
        )
        .await?;
        let params_json = repo::backtest_params_json(
            &req.params.map,
            &req.params.order,
            &req.buy_rule,
            req.hold_days,
        );
        let run_id = repo::save_backtest_run(
            &st.db,
            &req.strategy,
            &req.start,
            &req.end,
            &params_json,
            &r.metrics_json,
        )
        .await?;
        let mut v = r.value;
        if let Value::Object(ref mut m) = v {
            m.insert("run_id".into(), Value::from(run_id));
        }
        Ok(v)
    })?;
    Ok(success(json!({"task_id": tid, "status": "running"})))
}

// ---------------------------------------------------------------- 任务轮询
async fn task_of(state: &AppState, tid: &str) -> AppResult<Json<Value>> {
    match state.tasks.get(tid) {
        None => Err(AppError::not_found("任务不存在或已过期")),
        Some(t) => Ok(success(t)),
    }
}

async fn pick_task(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(tid): ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    task_of(&state, &tid).await
}

async fn pick_perf_task(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(tid): ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    task_of(&state, &tid).await
}

async fn backtest_task(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(tid): ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    task_of(&state, &tid).await
}

// ---------------------------------------------------------------- 回测历史
#[derive(Debug, Deserialize)]
struct RunsQuery {
    #[serde(default = "limit_default")]
    limit: i64,
}
fn limit_default() -> i64 {
    20
}

async fn backtest_runs(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<RunsQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let runs = crate::db::fetch_all(
        &state.db,
        "SELECT * FROM backtest_runs ORDER BY id DESC LIMIT ?",
        &[crate::db::DbVal::Int(q.limit)],
    )
    .await?;
    Ok(success(json!({"runs": runs})))
}

// ---------------------------------------------------------------- 日线
#[derive(Debug, Deserialize, Default)]
struct KlineQuery {
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
    #[serde(default = "default_qfq")]
    adjust: String,
}
fn default_qfq() -> String {
    "qfq".into()
}

/// 取日线（复权口径 qfq 默认 / hfq / none）。
async fn kline(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    ApiQuery(q): ApiQuery<KlineQuery>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    if crate::codes::is_bj_code(&code) {
        return Err(AppError::bad_request(crate::codes::BJ_REJECT));
    }
    let adj =
        crate::adjust::normalize_adjust(Some(&q.adjust), "qfq").map_err(AppError::bad_request)?;
    let raw_auth = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let principal = crate::security::resolve_token(&state, &crate::security::read_token(raw_auth))
        .await
        .ok()
        .flatten();
    let is_admin = principal.map(|p| p.has_perm("data:write")).unwrap_or(false);
    let today = crate::time::today_ymd();
    let end = if q.end.is_empty() {
        today
    } else {
        q.end.clone()
    };
    let start = if q.start.is_empty() {
        (crate::time::now_cn().date_naive() - chrono::Duration::days(400))
            .format("%Y%m%d")
            .to_string()
    } else {
        q.start.clone()
    };
    let newest = store::get_kline_last_date(&state.db, &code).await?;
    if newest.is_some() {
        let _ = crate::factor::sync_adj_factor(&state.http, &state.db, &code, false).await;
    }
    let mut rows = store::get_kline_chart(&state.db, &code, &start, &end, &adj).await?;
    let covered = rows_len_ok(&rows, newest.as_deref(), &end);
    if covered {
        return Ok(success(json!({"code": code, "kline": rows, "adjust": adj})));
    }
    if !is_admin {
        return Ok(success(json!({
            "code": code, "kline": rows, "adjust": adj,
            "error": "本地日线未覆盖该区间，游客仅可查看已入库数据（管理员登录后可自动抓取）",
        })));
    }
    let (sd, ed) = (
        crate::time::parse_ymd(&start).unwrap_or_else(|| crate::time::now_cn().date_naive()),
        crate::time::parse_ymd(&end).unwrap_or_else(|| crate::time::now_cn().date_naive()),
    );
    match store::ensure_kline_tx(
        &state.http,
        &state.db,
        state.ths.as_ref(),
        Some(&state.config.tdx),
        &code,
        sd,
        ed,
    )
    .await
    {
        Ok(_) => {
            rows = store::get_kline_chart(&state.db, &code, &start, &end, &adj).await?;
        }
        Err(e) => {
            return Ok(success(json!({
                "code": code, "kline": rows, "adjust": adj,
                "error": e.message().chars().take(200).collect::<String>(),
            })));
        }
    }
    Ok(success(json!({"code": code, "kline": rows, "adjust": adj})))
}

fn rows_len_ok(rows: &[crate::db::RowMap], newest: Option<&str>, end: &str) -> bool {
    !rows.is_empty() && newest.map(|n| n >= end).unwrap_or(false)
}

// ---------------------------------------------------------- 收益统计
#[derive(Debug, Deserialize)]
struct ReconcileQuery {
    #[serde(default = "default_5")]
    max_age: i64,
}

async fn pick_perf_reconcile(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<ReconcileQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    if q.max_age < 0 {
        return Err(AppError::unprocessable(
            "max_age: Input should be greater than or equal to 0",
        ));
    }
    if q.max_age > 365 {
        return Err(AppError::unprocessable(
            "max_age: Input should be less than or equal to 365",
        ));
    }
    let out = pick_perf::reconcile_orphans(&state, "", q.max_age).await?;
    Ok(success(out))
}

#[derive(Debug, Deserialize)]
struct PickPerfRunQuery {
    #[serde(default = "default_12")]
    days: i64,
    #[serde(default)]
    end: String,
    #[serde(default)]
    force: Option<String>,
    #[serde(default)]
    dates: String,
}

async fn pick_perf_run(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<PickPerfRunQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    let force = parse_query_bool(q.force.as_deref(), false, "force")?;
    let only: Vec<String> = q
        .dates
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let only_opt = if only.is_empty() { None } else { Some(only) };
    let days = q.days.clamp(1, 60);
    let end = q.end;
    let st = state.clone();
    let tid = state.tasks.submit(move || async move {
        pick_perf::run_recent(&st, &end, days, None, force, only_opt.as_deref()).await
    })?;
    Ok(success(json!({"task_id": tid, "status": "running"})))
}

#[derive(Debug, Deserialize)]
struct PerfRowsQuery {
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
    #[serde(default)]
    strategy: String,
    #[serde(default)]
    signal_date: String,
    #[serde(default)]
    include_avoid: Option<String>,
    #[serde(default = "page_one")]
    page: i64,
    #[serde(default = "perf_page_size")]
    page_size: i64,
}
fn page_one() -> i64 {
    1
}
fn perf_page_size() -> i64 {
    200
}

/// strategy_pick_perf 查询条件（list/count 共用）。
fn perf_filters(
    start: &str,
    end: &str,
    strategy: &str,
    signal_date: &str,
    only_tradeable: bool,
) -> (String, Vec<crate::db::DbVal>) {
    use crate::db::DbVal;
    let mut clauses: Vec<&str> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    if !start.is_empty() {
        clauses.push("signal_date >= ?");
        binds.push(DbVal::text(start));
    }
    if !end.is_empty() {
        clauses.push("signal_date <= ?");
        binds.push(DbVal::text(end));
    }
    if !strategy.is_empty() {
        clauses.push("strategy = ?");
        binds.push(DbVal::text(strategy));
    }
    if !signal_date.is_empty() {
        clauses.push("signal_date = ?");
        binds.push(DbVal::text(signal_date));
    }
    if only_tradeable {
        clauses.push("tradeable = 1");
    }
    let where_ = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    (where_, binds)
}

async fn pick_perf_rows(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<PerfRowsQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("pick:run")?;
    if q.page < 1 {
        return Err(AppError::unprocessable(
            "page: Input should be greater than or equal to 1",
        ));
    }
    if q.page_size < 1 {
        return Err(AppError::unprocessable(
            "page_size: Input should be greater than or equal to 1",
        ));
    }
    if q.page_size > 200 {
        return Err(AppError::unprocessable(
            "page_size: Input should be less than or equal to 200",
        ));
    }
    let include_avoid = parse_query_bool(q.include_avoid.as_deref(), true, "include_avoid")?;
    let (where_, binds) = perf_filters(
        &q.start,
        &q.end,
        &q.strategy,
        &q.signal_date,
        !include_avoid,
    );
    let total = crate::db::count(
        &state.db,
        &format!("SELECT COUNT(*) FROM strategy_pick_perf{where_}"),
        &binds,
    )
    .await?;
    let pages = ((total + q.page_size - 1) / q.page_size).max(1);
    let page = q.page.clamp(1, pages);
    let mut binds_page = binds.clone();
    binds_page.push(crate::db::DbVal::Int(q.page_size));
    binds_page.push(crate::db::DbVal::Int((page - 1) * q.page_size));
    let rows = crate::db::fetch_all(
        &state.db,
        &format!(
            "SELECT * FROM strategy_pick_perf{where_} ORDER BY signal_date, strategy, score DESC LIMIT ? OFFSET ?"
        ),
        &binds_page,
    )
    .await?;

    // 存量行可能 name 为空：按页补一次 stock_list，只影响展示
    let missing: Vec<String> = rows
        .iter()
        .filter(|r| {
            r.get("name")
                .and_then(Value::as_str)
                .map(|n| n.trim().is_empty())
                .unwrap_or(true)
        })
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if !missing.is_empty() {
        names = repo::stock_name_map(&state.db, &missing).await?;
    }
    let items: Vec<Value> = rows
        .into_iter()
        .map(|mut r| {
            let empty = r
                .get("name")
                .and_then(Value::as_str)
                .map(|n| n.trim().is_empty())
                .unwrap_or(true);
            if empty {
                if let Some(n) = r
                    .get("code")
                    .and_then(Value::as_str)
                    .and_then(|c| names.get(c))
                {
                    r.insert("name".into(), Value::from(n.clone()));
                }
            }
            let mut labeled = r.clone();
            for (dst, src) in [
                ("ret_auction_auction", "r_oo"),
                ("ret_auction_close", "r_oc"),
                ("ret_close_auction", "r_co"),
                ("ret_close_close", "r_cc"),
            ] {
                labeled.insert(dst.into(), r.get(src).cloned().unwrap_or(Value::Null));
            }
            Value::Object(labeled)
        })
        .collect();
    Ok(crate::response::paginated(
        items,
        total as usize,
        page as usize,
        q.page_size as usize,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_unique_and_nonempty() {
        let ids: std::collections::HashSet<&str> = STRATEGIES.iter().map(|(k, _, _)| *k).collect();
        assert_eq!(ids.len(), 9);
        assert!(STRATEGIES
            .iter()
            .all(|(_, label, modes)| !label.is_empty() && !modes.is_empty()));
    }

    #[test]
    fn pick_request_defaults_and_validation() {
        let req: PickRequest = serde_json::from_str(r#"{"date":"20260105"}"#).unwrap();
        assert_eq!(req.strategy, "stock-skill");
        assert_eq!(req.buy_timing, "auction");
        assert!(req.params.is_empty());
        assert!(req.include_avoid);
        assert_eq!(req.top_n, 60);

        let req2: PickRequest = serde_json::from_str(
            r#"{"date":"20260105","include_avoid":"false","top_n":"30","params":{"top_n":5}}"#,
        )
        .unwrap();
        assert!(!req2.include_avoid);
        assert_eq!(req2.top_n, 30);
        assert_eq!(req2.params.get("top_n").and_then(Value::as_i64), Some(5));

        // 缺 date / 非法 bool / 非法 int / params=null 都是 422
        assert!(serde_json::from_str::<PickRequest>(r#"{}"#).is_err());
        assert!(
            serde_json::from_str::<PickRequest>(r#"{"date":"20260105","include_avoid":2}"#)
                .is_err()
        );
        assert!(serde_json::from_str::<PickRequest>(
            r#"{"date":"20260105","include_avoid":"xyz"}"#
        )
        .is_err());
        assert!(
            serde_json::from_str::<PickRequest>(r#"{"date":"20260105","top_n":60.5}"#).is_err()
        );
        assert!(
            serde_json::from_str::<PickRequest>(r#"{"date":"20260105","params":null}"#).is_err()
        );
        assert!(serde_json::from_str::<PickRequest>(r#"{"date":"20260105","top_n":true}"#).is_ok());
    }

    #[test]
    fn backtest_request_defaults() {
        let req: BacktestRequest =
            serde_json::from_str(r#"{"start":"20260101","end":"20260105"}"#).unwrap();
        assert_eq!(req.strategy, "stock-skill");
        assert_eq!(req.buy_rule, "confirm");
        assert_eq!(req.hold_days, 1);
        assert!(req.params.map.is_empty());
        assert!(serde_json::from_str::<BacktestRequest>(r#"{"start":"20260101"}"#).is_err());
    }

    #[test]
    fn query_bool_validation() {
        assert!(parse_query_bool(None, true, "x").unwrap());
        assert!(!parse_query_bool(Some("false"), true, "x").unwrap());
        assert!(!parse_query_bool(Some("0"), true, "x").unwrap());
        assert!(parse_query_bool(Some("yes"), false, "x").unwrap());
        assert!(parse_query_bool(Some(""), true, "x").is_err());
        assert!(parse_query_bool(Some("xyz"), true, "x").is_err());
        let e = parse_query_bool(Some("xyz"), true, "include_avoid").unwrap_err();
        assert_eq!(e.status(), 422);
    }
}
