//! 模拟游戏：盲K训练（日线/当日分时）双玩法（纯判断 / 模拟交易）。
pub mod engine;
pub mod store;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use rand::seq::SliceRandom;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::response::{paginated, success};
use crate::security::AuthUser;
use crate::state::AppState;

use self::engine::{clamp, i, s, snapshot, HIDDEN};
use self::store as gstore;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/game/new", post(new_game))
        .route("/api/game/task/{tid}", get(game_task))
        .route("/api/game/history", get(history))
        .route("/api/game/{sid}", get(detail).delete(remove))
        .route("/api/game/{sid}/action", post(action))
}

#[derive(Debug, Clone, Deserialize)]
struct GameNewRequest {
    #[serde(default = "mode_default")]
    mode: String,
    #[serde(default = "style_default")]
    style: String,
    #[serde(default = "days_default")]
    days: i64,
    #[serde(default = "warm_default")]
    warm_start: i64,
    #[serde(default = "blind_default")]
    blind: bool,
    #[serde(default)]
    code: Option<String>,
    #[serde(default = "capital_default")]
    capital: f64,
}
fn mode_default() -> String {
    "daily".into()
}
fn style_default() -> String {
    "verdict".into()
}
fn days_default() -> i64 {
    60
}
fn warm_default() -> i64 {
    30
}
fn blind_default() -> bool {
    true
}
fn capital_default() -> f64 {
    200_000.0
}

#[derive(Debug, Deserialize)]
struct GameActionRequest {
    #[serde(default = "action_default")]
    action: String,
    #[serde(default)]
    predict: Option<String>,
    #[serde(default)]
    trade: Option<String>,
}
fn action_default() -> String {
    "predict".into()
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    #[serde(default = "page_default")]
    page: i64,
    #[serde(default = "page_size_default")]
    page_size: i64,
}
fn page_default() -> i64 {
    1
}
fn page_size_default() -> i64 {
    10
}

/// 可做游戏对局的标的：沪深主板 + 创业板，排除 ST/退市整理与科创板。
fn eligible(univ: Vec<RowMap>) -> Vec<RowMap> {
    const ALLOW: [&str; 10] = [
        "600", "601", "603", "605", "000", "001", "002", "003", "300", "301",
    ];
    univ.into_iter()
        .filter(|u| {
            let code = s(u, "code");
            if !ALLOW.iter().any(|p| code.starts_with(p)) {
                return false;
            }
            let name = s(u, "name");
            !(name.to_uppercase().contains("ST") || name.contains('退'))
        })
        .collect()
}

async fn stock_universe(state: &AppState) -> AppResult<Vec<RowMap>> {
    Ok(eligible(crate::store::get_stock_list(&state.db).await?))
}

async fn stock_name(state: &AppState, code: &str) -> String {
    crate::store::get_stock_list(&state.db)
        .await
        .unwrap_or_default()
        .iter()
        .find(|u| s(u, "code") == code)
        .map(|u| s(u, "name"))
        .unwrap_or_default()
}

fn bars_from_rows(rows: &[RowMap], days: i64) -> Vec<RowMap> {
    let start = rows.len().saturating_sub(days.max(0) as usize);
    rows[start..]
        .iter()
        .enumerate()
        .map(|(idx, b)| {
            let mut r = RowMap::new();
            r.insert("day".into(), json!(idx as i64));
            for k in ["date", "open", "high", "low", "close", "volume", "amount"] {
                r.insert(k.into(), b.get(k).cloned().unwrap_or(Value::Null));
            }
            for k in [
                "raw_open",
                "raw_high",
                "raw_low",
                "raw_close",
                "ref_close",
                "pct",
            ] {
                if let Some(v) = b.get(k) {
                    r.insert(k.into(), v.clone());
                }
            }
            r
        })
        .collect()
}

fn bars_from_trend(tr: &Value) -> Vec<RowMap> {
    tr.get("points")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            let mut r = RowMap::new();
            r.insert("day".into(), json!(idx as i64));
            r.insert("date".into(), p.get("time").cloned().unwrap_or(Value::Null));
            r.insert("open".into(), p.get("open").cloned().unwrap_or(Value::Null));
            r.insert("high".into(), p.get("high").cloned().unwrap_or(Value::Null));
            r.insert("low".into(), p.get("low").cloned().unwrap_or(Value::Null));
            r.insert(
                "close".into(),
                p.get("price").cloned().unwrap_or(Value::Null),
            );
            r.insert(
                "volume".into(),
                p.get("volume").cloned().unwrap_or(Value::Null),
            );
            r.insert(
                "amount".into(),
                p.get("amount").cloned().unwrap_or(Value::Null),
            );
            r
        })
        .collect()
}

/// 随机挑一只可选手并补齐日线，返回 (code, name, 全量日线)。
async fn pick_daily(state: &AppState) -> AppResult<(String, String, Vec<RowMap>)> {
    let mut univ = stock_universe(state).await?;
    if univ.is_empty() {
        return Err(AppError::bad_request(
            "股票池为空，请先在『数据』页抓取全市场代码表",
        ));
    }
    univ.shuffle(&mut rand::thread_rng());
    let end = crate::time::now_cn().date_naive();
    let start = end - chrono::Duration::days(620);
    for u in univ {
        let code = s(&u, "code");
        let name = s(&u, "name");
        if crate::store::ensure_kline_tx(
            &state.http,
            &state.db,
            state.ths.as_ref(),
            Some(&state.config.tdx),
            &code,
            start,
            end,
        )
        .await
        .is_err()
        {
            continue;
        }
        let rows =
            crate::store::get_kline_adjust(&state.db, &code, "19000101", "21000101", "qfq", None)
                .await
                .unwrap_or_default();
        if rows.len() < 20 {
            continue;
        }
        return Ok((code, name, rows));
    }
    Err(AppError::bad_gateway("暂无可用的随机股票，请稍后重试"))
}

/// 随机抽一只并拉当日分时；逐只尝试直到成功（上限 8 只）。
async fn pick_intraday(state: &AppState) -> AppResult<(String, String, Value)> {
    let mut univ = stock_universe(state).await?;
    if univ.is_empty() {
        return Err(AppError::bad_request(
            "股票池为空，请先在『数据』页抓取全市场代码表",
        ));
    }
    univ.shuffle(&mut rand::thread_rng());
    let mut err = String::new();
    for u in univ.iter().take(8) {
        let code = s(u, "code");
        match crate::modules::common::fetch_intraday_trend(&state.http, &code).await {
            Ok(tr) => return Ok((code, s(u, "name"), tr)),
            Err(e) => err = e.message(),
        }
    }
    Err(AppError::bad_gateway(format!("暂无可用的随机分时: {err}")))
}

async fn create_game(state: &AppState, req: GameNewRequest) -> AppResult<Value> {
    if req
        .code
        .as_deref()
        .map(|c| !c.is_empty() && crate::codes::is_bj_code(c))
        .unwrap_or(false)
    {
        return Err(AppError::bad_request(crate::codes::BJ_REJECT));
    }
    let mode = if req.mode == "daily" || req.mode == "intraday" {
        req.mode.clone()
    } else {
        "daily".into()
    };
    let style = if req.style == "verdict" || req.style == "trade" {
        req.style.clone()
    } else {
        "verdict".into()
    };
    let days = req.days.clamp(5, 500);
    let mut warm_start = req.warm_start.clamp(1, (days - 1).max(1));
    let capital = req.capital.max(10_000.0);
    let mut code = req.code.clone().unwrap_or_default();

    let (name, bars, start_date, end_date) = if mode == "intraday" {
        let (tr, name) = if !code.is_empty() {
            let tr = crate::modules::common::fetch_intraday_trend(&state.http, &code).await?;
            let name = stock_name(state, &code).await;
            (tr, name)
        } else {
            let (c, n, tr) = pick_intraday(state).await?;
            code = c;
            (tr, n)
        };
        let bars = bars_from_trend(&tr);
        warm_start = warm_start.min(bars.len() as i64 - 1);
        let date = tr
            .get("date")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
            .map(str::to_string)
            .or_else(|| {
                bars.first().map(|b| {
                    s(b, "date")
                        .chars()
                        .take(10)
                        .collect::<String>()
                        .replace('-', "")
                })
            });
        (name, bars, date.clone(), date)
    } else {
        let (name, rows) = if !code.is_empty() {
            let rows = crate::store::get_kline_adjust(
                &state.db, &code, "19000101", "21000101", "qfq", None,
            )
            .await?;
            if rows.len() < 5 {
                return Err(AppError::bad_request(
                    "该股票无本地日线，请先在『数据』页抓取该股票区间",
                ));
            }
            (stock_name(state, &code).await, rows)
        } else {
            let (c, n, rows) = pick_daily(state).await?;
            code = c;
            (n, rows)
        };
        let bars = bars_from_rows(&rows, days);
        warm_start = warm_start.min(bars.len() as i64 - 1);
        let start = bars.first().map(|b| s(b, "date"));
        let end = bars.last().map(|b| s(b, "date"));
        (name, bars, start, end)
    };

    if bars.len() < 5 {
        return Err(AppError::bad_gateway("数据不足，无法训练"));
    }

    let sid = gstore::create_session(state, capital, bars.len() as i64).await?;
    gstore::save_bars(state, sid, &bars).await?;
    gstore::update_session(
        state,
        sid,
        &[
            ("mode", crate::db::DbVal::text(&mode)),
            ("style", crate::db::DbVal::text(&style)),
            (
                "blind",
                crate::db::DbVal::Int(if req.blind { 1 } else { 0 }),
            ),
            ("warm_start", crate::db::DbVal::Int(warm_start)),
            ("code", crate::db::DbVal::text(&code)),
            ("name", crate::db::DbVal::text(&name)),
            ("day_index", crate::db::DbVal::Int(warm_start)),
            ("start_date", crate::db::DbVal::opt_text(start_date)),
            ("end_date", crate::db::DbVal::opt_text(end_date)),
        ],
    )
    .await?;
    gstore::add_step(
        state,
        sid,
        0,
        &[
            ("date", bars[0].get("date").cloned().unwrap_or(Value::Null)),
            (
                "close",
                bars[0].get("close").cloned().unwrap_or(Value::Null),
            ),
            ("action", json!("init")),
        ],
    )
    .await?;
    let session = gstore::get_session(state, sid)
        .await?
        .ok_or_else(|| AppError::Other("创建训练失败".into()))?;
    snapshot(state, &session, &bars, warm_start).await
}

async fn new_game(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(req): ApiJson<GameNewRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("game:play")?;
    if req
        .code
        .as_deref()
        .map(|c| !c.is_empty() && crate::codes::is_bj_code(c))
        .unwrap_or(false)
    {
        return Err(AppError::bad_request(crate::codes::BJ_REJECT));
    }
    let st = state.clone();
    let tid = state
        .tasks
        .submit(|| async move { create_game(&st, req).await })?;
    Ok(success(json!({"task_id": tid, "status": "running"})))
}

async fn game_task(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(tid): ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("game:play")?;
    match state.tasks.get(&tid) {
        None => Err(AppError::not_found("任务不存在或已过期")),
        Some(t) => Ok(success(t)),
    }
}

async fn action(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(sid): ApiPath<i64>,
    ApiJson(req): ApiJson<GameActionRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("game:play")?;
    let Some(mut session) = gstore::get_session(&state, sid).await? else {
        return Err(AppError::not_found("训练不存在"));
    };
    if s(&session, "status") != "active" {
        return Err(AppError::bad_request("训练已结束"));
    }
    let bars = gstore::get_bars(&state, sid).await?;
    let style = {
        let v = s(&session, "style");
        if v.is_empty() {
            "verdict".to_string()
        } else {
            v
        }
    };
    let day = i(&session, "day_index");
    let ended = day >= bars.len() as i64;

    if req.action == "finish" || ended {
        engine::finish(&state, sid, &mut session, &bars).await?;
        let s2 = gstore::get_session(&state, sid).await?.unwrap_or_default();
        let snap = snapshot(&state, &s2, &bars, bars.len() as i64).await?;
        return Ok(success(snap));
    }

    if style == "trade" {
        let trade = req.trade.clone().unwrap_or_default();
        if req.action != "trade" || !["buy", "sell", "hold"].contains(&trade.as_str()) {
            return Err(AppError::bad_request(
                "模拟交易需选择 买入/卖出/观望 或 结束",
            ));
        }
        let price = bars
            .get(day as usize)
            .and_then(|b| b.get("close"))
            .and_then(Value::as_f64);
        let Some(price) = price else {
            return Err(AppError::bad_request("K线数据缺失，无法交易"));
        };
        if trade == "buy" {
            if i(&session, "position") > 0 {
                return Err(AppError::bad_request("已持仓，须先卖出"));
            }
            engine::execute_buy(&state, sid, &mut session, price, day, &bars).await?;
        } else if trade == "sell" {
            let date = s(&bars[day as usize], "date");
            engine::execute_sell(&state, sid, &mut session, price, day, &date).await?;
        } else {
            let cash = engine::round2(engine::f(&session, "cash"));
            let assets = engine::round2(cash + i(&session, "position") as f64 * price);
            let realized = engine::round2(engine::f(&session, "realized"));
            gstore::add_step(
                &state,
                sid,
                day,
                &[
                    (
                        "date",
                        bars[day as usize]
                            .get("date")
                            .cloned()
                            .unwrap_or(Value::Null),
                    ),
                    ("close", json!(price)),
                    ("action", json!("trade")),
                    ("position", json!(i(&session, "position"))),
                    ("cash", json!(cash)),
                    ("assets", json!(assets)),
                    ("realized", json!(realized)),
                ],
            )
            .await?;
        }
    } else {
        let predict = req.predict.clone().unwrap_or_default();
        if req.action != "predict" || !["up", "down"].contains(&predict.as_str()) {
            return Err(AppError::bad_request("纯判断仅支持 预测涨/跌 或 结束"));
        }
        let price = bars
            .get(day as usize)
            .and_then(|b| b.get("close"))
            .and_then(Value::as_f64);
        let prev = if day > 0 {
            bars.get((day - 1) as usize)
                .and_then(|b| b.get("close"))
                .and_then(Value::as_f64)
        } else {
            None
        };
        let (Some(price), Some(prev)) = (price, prev) else {
            return Err(AppError::bad_request("K线数据缺失，无法比较涨跌"));
        };
        let actual = if price >= prev { "up" } else { "down" };
        let hit = if predict == actual { 1 } else { 0 };
        gstore::add_step(
            &state,
            sid,
            day,
            &[
                (
                    "date",
                    bars[day as usize]
                        .get("date")
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
                ("close", json!(price)),
                ("action", json!("predict")),
                ("predict", json!(predict)),
                ("hit", json!(hit)),
            ],
        )
        .await?;
    }

    let new_day = day + 1;
    gstore::update_session(
        &state,
        sid,
        &[
            ("day_index", crate::db::DbVal::Int(new_day)),
            ("position", crate::db::DbVal::Int(i(&session, "position"))),
            ("cash", crate::db::DbVal::Real(engine::f(&session, "cash"))),
            (
                "cost_basis",
                crate::db::DbVal::Real(engine::f(&session, "cost_basis")),
            ),
        ],
    )
    .await?;
    if new_day >= bars.len() as i64 {
        let mut s2 = gstore::get_session(&state, sid).await?.unwrap_or_default();
        engine::finish(&state, sid, &mut s2, &bars).await?;
    }
    let s2 = gstore::get_session(&state, sid).await?.unwrap_or_default();
    let snap = snapshot(&state, &s2, &bars, new_day.min(bars.len() as i64)).await?;
    Ok(success(snap))
}

async fn history(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<HistoryQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("game:play")?;
    let page_size = clamp(q.page_size, 1, 100);
    let total = gstore::count_sessions(&state).await?;
    let pages = ((total + page_size - 1) / page_size).max(1);
    let page = clamp(q.page, 1, pages);
    let rows = gstore::list_sessions(&state, page_size, (page - 1) * page_size).await?;
    let mut out: Vec<Value> = Vec::new();
    for sess in rows {
        let live = s(&sess, "status") == "active";
        let blind = engine::truthy(&sess, "blind");
        let hidden = blind && live;
        let metrics: Value = sess
            .get("metrics_json")
            .and_then(Value::as_str)
            .filter(|x| !x.is_empty())
            .and_then(|x| serde_json::from_str(x).ok())
            .unwrap_or_else(|| json!({}));
        let mode = {
            let v = s(&sess, "mode");
            if v.is_empty() {
                "daily".to_string()
            } else {
                v
            }
        };
        let style = {
            let v = s(&sess, "style");
            if v.is_empty() {
                "verdict".to_string()
            } else {
                v
            }
        };
        out.push(json!({
            "id": i(&sess, "id"),
            "mode": mode,
            "style": style,
            "blind": blind,
            "code": if hidden { HIDDEN.to_string() } else { s(&sess, "code") },
            "name": if hidden { HIDDEN.to_string() } else { s(&sess, "name") },
            "days": sess.get("days").cloned().unwrap_or(Value::Null),
            "status": s(&sess, "status"),
            "start_date": sess.get("start_date").cloned().unwrap_or(Value::Null),
            "end_date": sess.get("end_date").cloned().unwrap_or(Value::Null),
            "final_assets": sess.get("final_assets").cloned().unwrap_or(Value::Null),
            "final_ret_pct": sess.get("final_ret_pct").cloned().unwrap_or(Value::Null),
            "created_at": sess.get("created_at").cloned().unwrap_or(Value::Null),
            "metrics": metrics,
        }));
    }
    Ok(paginated(
        out,
        total as usize,
        page as usize,
        page_size as usize,
    ))
}

async fn detail(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(sid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("game:play")?;
    let Some(sess) = gstore::get_session(&state, sid).await? else {
        return Err(AppError::not_found("训练不存在"));
    };
    let bars = gstore::get_bars(&state, sid).await?;
    let visible = if s(&sess, "status") == "finished" {
        bars.len() as i64
    } else {
        clamp(i(&sess, "day_index"), 1, bars.len() as i64)
    };
    let snap = snapshot(&state, &sess, &bars, visible).await?;
    Ok(success(snap))
}

async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(sid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("game:play")?;
    let rows = gstore::delete_session(&state, sid).await?;
    Ok(success(json!({"deleted": rows})))
}
