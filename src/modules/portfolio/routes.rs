//! 组合接口（8 条，全部要求 `portfolio:write`）。
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::DbVal;
use crate::error::{AppError, AppResult};
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::response::{paginated, success};
use crate::security::AuthUser;
use crate::state::AppState;

use super::service::{self, row_f, row_i, row_s};
use super::store as pstore;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/portfolio/new", post(new_portfolio))
        .route("/api/portfolio/list", get(list_portfolios))
        .route("/api/portfolio/search", get(search_code))
        .route(
            "/api/portfolio/{pid}",
            get(detail).put(rename).delete(remove),
        )
        .route("/api/portfolio/{pid}/trade", post(trade))
        .route("/api/portfolio/{pid}/refresh", post(refresh))
}

fn default_name() -> String {
    "我的组合".into()
}
fn default_capital() -> f64 {
    200_000.0
}
fn default_page() -> i64 {
    1
}
fn default_page_size() -> i64 {
    10
}

#[derive(Debug, Deserialize)]
struct NewReq {
    #[serde(default = "default_name")]
    name: String,
    #[serde(default = "default_capital")]
    capital: f64,
}

#[derive(Debug, Deserialize)]
struct RenameReq {
    name: String,
}

#[derive(Debug, Deserialize)]
struct TradeReq {
    side: String,
    code: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    price: Option<f64>,
    #[serde(default)]
    shares: Option<i64>,
    #[serde(default)]
    amount: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    #[serde(default = "default_page")]
    page: i64,
    #[serde(default = "default_page_size")]
    page_size: i64,
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default = "default_limit")]
    limit: i64,
}
fn default_limit() -> i64 {
    12
}

async fn new_portfolio(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(req): ApiJson<NewReq>,
) -> AppResult<Json<Value>> {
    user.require_perm("portfolio:write")?;
    let capital = req.capital.max(1_000.0);
    let name = service::clean_name(Some(&req.name));
    let pid = pstore::create_portfolio(&state, &name, capital).await?;
    let snap = service::snapshot(&state, pid).await?;
    let mut out = snap;
    if let Value::Object(ref mut m) = out {
        m.insert("id".into(), json!(pid));
    }
    Ok(success(out))
}

async fn list_portfolios(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("portfolio:write")?;
    let page_size = q.page_size.clamp(1, 100);
    let total = pstore::count_portfolios(&state).await? as usize;
    let pages = (total.div_ceil(page_size as usize)).max(1) as i64;
    let page = q.page.clamp(1, pages);
    let rows = pstore::list_portfolios(&state, page_size, (page - 1) * page_size).await?;
    let mut out: Vec<Value> = Vec::new();
    for s in rows {
        let pid = row_i(&s, "id");
        let nav_rows = pstore::get_nav(&state, pid).await?;
        let trades = pstore::get_trades(&state, pid).await?;
        let positions = pstore::get_positions(&state, pid).await?;
        let m = service::metrics(&nav_rows, row_f(&s, "capital"), &trades);
        let mut item = json!({
            "id": pid,
            "name": row_s(&s, "name"),
            "capital": s.get("capital").cloned().unwrap_or(Value::Null),
            "cash": service::round2(row_f(&s, "cash")),
            "status": row_s(&s, "status"),
            "created_at": s.get("created_at").cloned().unwrap_or(Value::Null),
            "updated_at": s.get("updated_at").cloned().unwrap_or(Value::Null),
            "position_count": positions.len(),
        });
        if let Value::Object(ref mut obj) = item {
            for (k, v) in m {
                obj.insert(k, v);
            }
        }
        out.push(item);
    }
    Ok(paginated(out, total, page as usize, page_size as usize))
}

async fn search_code(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<SearchQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("portfolio:write")?;
    let items = service::search(&state, q.q.as_deref().unwrap_or(""), q.limit).await;
    Ok(success(json!({"items": items})))
}

async fn detail(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(pid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("portfolio:write")?;
    let snap = service::snapshot(&state, pid).await?;
    if snap.get("portfolio").map(Value::is_null).unwrap_or(true) {
        return Err(AppError::not_found("组合不存在"));
    }
    Ok(success(snap))
}

async fn rename(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(pid): ApiPath<i64>,
    ApiJson(req): ApiJson<RenameReq>,
) -> AppResult<Json<Value>> {
    user.require_perm("portfolio:write")?;
    if pstore::get_portfolio(&state, pid).await?.is_none() {
        return Err(AppError::not_found("组合不存在"));
    }
    let name = service::clean_name(Some(&req.name));
    pstore::update_portfolio(&state, pid, &[("name", DbVal::text(&name))]).await?;
    Ok(success(json!({"ok": true, "id": pid, "name": name})))
}

async fn trade(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(pid): ApiPath<i64>,
    ApiJson(req): ApiJson<TradeReq>,
) -> AppResult<Json<Value>> {
    user.require_perm("portfolio:write")?;
    let Some(s) = pstore::get_portfolio(&state, pid).await? else {
        return Err(AppError::not_found("组合不存在"));
    };
    let side = req.side.trim().to_lowercase();
    if side != "buy" && side != "sell" {
        return Err(AppError::bad_request("side 仅支持 buy / sell"));
    }
    let code = service::valid_code(&req.code)?;
    let (price, date) =
        service::resolve_price(&state, &code, req.date.as_deref(), req.price).await?;
    let shares = service::resolve_shares(req.shares, req.amount, price, &side)?;
    let kind = service::kind_of(&code);
    let name = service::lookup_name(&state, &code).await;
    let amount = service::round2(price * shares as f64);
    let fee = service::fee(&side, kind, amount);
    let positions = pstore::get_positions(&state, pid).await?;
    let pos = positions.iter().find(|p| row_s(p, "code") == code).cloned();
    let cash = row_f(&s, "cash");

    if side == "buy" {
        let total_cost = service::round2(amount + fee);
        if cash + 1e-9 < total_cost {
            return Err(AppError::bad_request(format!(
                "现金不足：需 {total_cost:.2}，可用 {cash:.2}"
            )));
        }
        let mut pos_adj = pos.clone();
        if let Some(p) = pos_adj.as_mut() {
            if !row_s(p, "last_date").is_empty() || !row_s(p, "last_date").is_empty() {
                let last_d = row_s(p, "last_date");
                if !last_d.is_empty() && date > last_d {
                    let sm = service::series_of(&state, std::slice::from_ref(&code)).await;
                    service::adjust_position_shares(&state, pid, p, &date, sm.get(&code)).await?;
                }
            }
        }
        let old_eff = pos_adj
            .as_ref()
            .map(service::effective_shares)
            .unwrap_or(0.0);
        let old_cost = pos_adj
            .as_ref()
            .map(|p| row_f(p, "avg_cost"))
            .unwrap_or(0.0);
        let new_eff = old_eff + shares as f64;
        let (new_shares, new_frac) = service::split_effective(new_eff);
        let avg_cost = if new_eff != 0.0 {
            service::round4((old_cost * old_eff + amount + fee) / new_eff)
        } else {
            price
        };
        pstore::upsert_position(
            &state, pid, &code, &name, kind, new_shares, avg_cost, new_frac,
        )
        .await?;
        pstore::update_portfolio(
            &state,
            pid,
            &[("cash", DbVal::Real(service::round2(cash - total_cost)))],
        )
        .await?;
    } else {
        let mut pos_adj = pos.clone();
        if let Some(p) = pos_adj.as_mut() {
            let last_d = row_s(p, "last_date");
            if !last_d.is_empty() && date > last_d {
                let sm = service::series_of(&state, std::slice::from_ref(&code)).await;
                service::adjust_position_shares(&state, pid, p, &date, sm.get(&code)).await?;
            }
        }
        let Some(pos) = pos_adj.clone() else {
            return Err(AppError::bad_request(format!(
                "持仓不足：当前 0.00 股/份（含红利再投小数份额），需卖出 {shares}"
            )));
        };
        let eff = service::effective_shares(&pos);
        if eff + 1e-9 < shares as f64 {
            return Err(AppError::bad_request(format!(
                "持仓不足：当前 {eff:.2} 股/份（含红利再投小数份额），需卖出 {shares}"
            )));
        }
        let proceeds = service::round2(amount - fee);
        let pnl = service::round2(
            proceeds - pos.get("avg_cost").and_then(Value::as_f64).unwrap_or(0.0) * shares as f64,
        );
        let remain_eff = eff - shares as f64;
        if remain_eff <= 1e-9 {
            pstore::remove_position(&state, pid, &code).await?;
        } else {
            let (remain_shares, remain_frac) = service::split_effective(remain_eff);
            let pname = {
                let n = row_s(&pos, "name");
                if n.is_empty() {
                    name.clone()
                } else {
                    n
                }
            };
            let pkind = {
                let k = row_s(&pos, "kind");
                if k.is_empty() {
                    kind.to_string()
                } else {
                    k
                }
            };
            pstore::upsert_position(
                &state,
                pid,
                &code,
                &pname,
                &pkind,
                remain_shares,
                pos.get("avg_cost").and_then(Value::as_f64).unwrap_or(0.0),
                remain_frac,
            )
            .await?;
        }
        let trade_name = {
            let n = row_s(&pos, "name");
            if n.is_empty() {
                name.clone()
            } else {
                n
            }
        };
        pstore::add_trade(
            &state,
            pid,
            &code,
            &trade_name,
            "sell",
            &date,
            price,
            shares,
            amount,
            fee,
            Some(pnl),
        )
        .await?;
        let realized = row_f(&s, "realized");
        pstore::update_portfolio(
            &state,
            pid,
            &[
                ("cash", DbVal::Real(service::round2(cash + proceeds))),
                ("realized", DbVal::Real(service::round2(realized + pnl))),
            ],
        )
        .await?;
    }
    if side == "buy" {
        pstore::add_trade(
            &state, pid, &code, &name, "buy", &date, price, shares, amount, fee, None,
        )
        .await?;
    }

    let s2 = pstore::get_portfolio(&state, pid)
        .await?
        .ok_or_else(|| AppError::not_found("组合不存在"))?;
    let cur_positions = pstore::get_positions(&state, pid).await?;
    let pos_value = service::positions_value_at(&state, &cur_positions, &date).await;
    let nav = service::round2(row_f(&s2, "cash") + pos_value);
    pstore::save_nav(
        &state,
        pid,
        &date,
        nav,
        service::round2(row_f(&s2, "cash")),
        pos_value,
    )
    .await?;
    let snap = service::snapshot(&state, pid).await?;
    Ok(success(snap))
}

async fn refresh(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(pid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("portfolio:write")?;
    if pstore::get_portfolio(&state, pid).await?.is_none() {
        return Err(AppError::not_found("组合不存在"));
    }
    let mut positions = pstore::get_positions(&state, pid).await?;
    let codes: Vec<String> = positions.iter().map(|p| row_s(p, "code")).collect();
    let sm = service::series_of(&state, &codes).await;
    for pos in positions.iter_mut() {
        let code = row_s(pos, "code");
        if let Some(last) = service::latest_close(&state, &code).await {
            let close = row_f(&last, "close");
            let date = row_s(&last, "date");
            service::update_position_price(&state, pid, pos, close, &date, sm.get(&code)).await?;
        }
    }
    let snap = service::snapshot(&state, pid).await?;
    Ok(success(snap))
}

async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(pid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("portfolio:write")?;
    let rows = pstore::delete_portfolio(&state, pid).await?;
    Ok(success(json!({"deleted": rows})))
}
