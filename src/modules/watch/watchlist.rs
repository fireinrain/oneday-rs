//! 自选观察：自选列表 CRUD + 批量实时行情 + 提醒配置（对齐 `app/routers/watchlist.py`）。
use axum::extract::State;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::{AppError, AppResult};
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;
use crate::time::now_str;

use super::market_status;
use super::quotes::{fetch_quotes, fetch_quotes_full};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/watchlist",
            get(list_watchlist)
                .post(add_watchlist)
                .delete(remove_watchlist_batch),
        )
        .route("/api/watchlist/import", post(import_watchlist))
        .route("/api/watchlist/quote", get(quote))
        .route("/api/watchlist/groups", get(list_groups).post(create_group))
        .route(
            "/api/watchlist/groups/{gid}",
            put(update_group).delete(delete_group),
        )
        .route("/api/watchlist/groups/{gid}/items", post(add_group_item))
        .route(
            "/api/watchlist/groups/{gid}/items/{wid}",
            delete(remove_group_item),
        )
        .route("/api/watchlist/{wid}", delete(remove_watchlist))
        .route("/api/watchlist/{wid}/alerts", put(set_alerts))
}

// ---------------------------------------------------------------- DTO
#[derive(Debug, Deserialize)]
struct AddIn {
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default = "default_kind")]
    kind: String,
}
fn default_kind() -> String {
    "stock".into()
}

#[derive(Debug, Deserialize)]
struct BatchRemoveIn {
    ids: Vec<i64>,
}

#[derive(Debug, Deserialize)]
struct AlertsIn {
    #[serde(default)]
    alert_pct_up: Option<f64>,
    #[serde(default)]
    alert_pct_down: Option<f64>,
    #[serde(default)]
    alert_price: Option<f64>,
    #[serde(default)]
    alert_price_down: Option<f64>,
    #[serde(default)]
    alert_ma: Option<i64>,
    #[serde(default)]
    alert_ma_dir: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ImportStockIn {
    code: String,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct ImportGroupIn {
    name: String,
    #[serde(default)]
    stocks: Vec<ImportStockIn>,
}

#[derive(Debug, Deserialize)]
struct WatchlistImportIn {
    #[serde(default)]
    groups: Vec<ImportGroupIn>,
    #[serde(default)]
    rows: Vec<ImportStockIn>,
    #[serde(default)]
    group_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct GroupCreateIn {
    name: String,
}

#[derive(Debug, Deserialize)]
struct GroupUpdateIn {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    sort_order: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct GroupItemIn {
    watchlist_id: i64,
    #[serde(default)]
    #[allow(dead_code)]
    group_id: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
struct ListQuery {
    #[serde(default)]
    with_quote: Option<String>,
    #[serde(default)]
    with_pct: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct QuoteQuery {
    #[serde(default)]
    codes: String,
}

// ---------------------------------------------------------------- handlers
async fn list_watchlist(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let with_quote =
        crate::extract::pydantic_bool_opt("with_quote", q.with_quote.as_deref())?.unwrap_or(true);
    let with_pct =
        crate::extract::pydantic_bool_opt("with_pct", q.with_pct.as_deref())?.unwrap_or(true);
    let mut items = list_all(&state).await?;
    if items.is_empty() {
        return Ok(success(
            json!({"items": [], "market_status": market_status()}),
        ));
    }
    if with_quote {
        let codes: Vec<String> = items
            .iter()
            .filter_map(|i| i.get("code").and_then(Value::as_str).map(str::to_string))
            .collect();
        let quotes = fetch_quotes(&state.http, &codes).await;
        for i in items.iter_mut() {
            let code = i
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(q) = quotes.get(&code) {
                i.insert("quote".into(), q.clone());
                let no_name = i
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::is_empty)
                    .unwrap_or(true);
                if no_name {
                    if let Some(n) = q.get("name").and_then(Value::as_str) {
                        if !n.is_empty() {
                            i.insert("name".into(), Value::from(n));
                        }
                    }
                }
            }
        }
    }
    let codes: Vec<String> = items
        .iter()
        .filter_map(|i| i.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    // 先刷新自选票复权因子（失败不阻断列表），并共享同一份因子序列。
    let _ = crate::factor::sync_adj_factors(&state.http, &state.db, &codes, 4).await;
    let series_map = crate::store::load_factor_series(&state.db, &codes)
        .await
        .unwrap_or_default();
    if with_pct {
        for i in items.iter_mut() {
            let code = i
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            for (k, v) in range_data(&state, &code, series_map.get(&code)).await {
                i.insert(k, v);
            }
        }
    }
    attach_since_pct(&state, &mut items, &series_map).await;
    Ok(success(
        json!({"items": items, "market_status": market_status()}),
    ))
}

async fn attach_since_pct(
    state: &AppState,
    items: &mut [RowMap],
    provided: &std::collections::HashMap<String, crate::adjust::FactorSeries>,
) {
    let need: Vec<String> = items
        .iter()
        .filter(|i| {
            i.get("add_price")
                .and_then(Value::as_f64)
                .map(|v| v != 0.0)
                .unwrap_or(false)
                && i.get("quote")
                    .and_then(|q| q.get("price"))
                    .and_then(Value::as_f64)
                    .is_some()
        })
        .map(|i| {
            i.get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .collect();
    let series_map = if need.is_empty() {
        std::collections::HashMap::new()
    } else if !provided.is_empty() {
        provided.clone()
    } else {
        let codes: Vec<String> = items
            .iter()
            .filter_map(|i| i.get("code").and_then(Value::as_str).map(str::to_string))
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        crate::store::load_factor_series(&state.db, &codes)
            .await
            .unwrap_or_default()
    };
    for i in items.iter_mut() {
        i.insert("since_pct".into(), Value::Null);
        let code = i
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ap = i.get("add_price").and_then(Value::as_f64);
        let qp = i
            .get("quote")
            .and_then(|q| q.get("price"))
            .and_then(Value::as_f64);
        let (Some(ap), Some(mut qp)) = (ap, qp) else {
            continue;
        };
        if ap <= 0.0 || !need.contains(&code) {
            continue;
        }
        let created = i.get("created_at").and_then(Value::as_str).unwrap_or("");
        let add_date: String = created
            .chars()
            .take(10)
            .collect::<String>()
            .replace('-', "");
        if let Some(series) = series_map.get(&code) {
            if add_date.len() == 8 && add_date.bytes().all(|b| b.is_ascii_digit()) {
                let f_add = series.at(&add_date);
                if f_add > 0.0 {
                    qp = qp * series.latest() / f_add;
                }
            }
        }
        let val = crate::modules::common::py_round((qp / ap - 1.0) * 100.0, 2);
        i.insert("since_pct".into(), json!(val));
    }
}

async fn add_watchlist(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<AddIn>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let code = body.code.trim().to_string();
    if code.is_empty() || code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return Err(AppError::bad_request("code 必须为 6 位数字"));
    }
    if crate::codes::is_bj_code(&code) {
        return Err(AppError::bad_request(crate::codes::BJ_REJECT));
    }
    let wid = add_one(&state, &code, body.name.trim(), &body.kind).await?;
    Ok(success(json!({"id": wid, "code": code})))
}

async fn import_watchlist(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<WatchlistImportIn>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let total: usize = body.groups.iter().map(|g| g.stocks.len()).sum::<usize>() + body.rows.len();
    if total > 500 {
        return Err(AppError::bad_request("单次最多导入 500 只自选"));
    }
    let groups: Vec<(String, Vec<(String, String)>)> = body
        .groups
        .iter()
        .map(|g| {
            (
                g.name.clone(),
                g.stocks
                    .iter()
                    .map(|s| (s.code.clone(), s.name.clone()))
                    .collect(),
            )
        })
        .collect();
    let rows: Vec<(String, String)> = body
        .rows
        .iter()
        .map(|s| (s.code.clone(), s.name.clone()))
        .collect();
    let result = import_all(&state, &groups, &rows, body.group_id).await?;
    Ok(success(result))
}

async fn remove_watchlist_batch(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<BatchRemoveIn>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    if body.ids.is_empty() {
        return Err(AppError::unprocessable(
            "ids: List should have at least 1 item after validation, not 0",
        ));
    }
    let mut ids: Vec<i64> = Vec::new();
    for id in body.ids {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.truncate(500);
    let removed = remove_many(&state, &ids).await?;
    Ok(success(json!({"ids": ids, "removed": removed})))
}

async fn remove_watchlist(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(wid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let n = db::execute(
        &state.db,
        "DELETE FROM watchlist WHERE id = ?",
        &[DbVal::Int(wid)],
    )
    .await?;
    if n == 0 {
        return Err(AppError::not_found("自选不存在"));
    }
    Ok(success(json!({"id": wid})))
}

async fn set_alerts(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(wid): ApiPath<i64>,
    ApiJson(body): ApiJson<AlertsIn>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let dir = body
        .alert_ma_dir
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "both".into());
    db::execute(
        &state.db,
        "UPDATE watchlist SET alert_pct_up=?, alert_pct_down=?, alert_price=?, \
         alert_price_down=?, alert_ma=?, alert_ma_dir=?, updated_at=? WHERE id=?",
        &[
            DbVal::opt_real(body.alert_pct_up),
            DbVal::opt_real(body.alert_pct_down),
            DbVal::opt_real(body.alert_price),
            DbVal::opt_real(body.alert_price_down),
            DbVal::opt_int(body.alert_ma),
            DbVal::Text(dir),
            DbVal::Text(now_str()),
            DbVal::Int(wid),
        ],
    )
    .await?;
    Ok(success(json!({"id": wid})))
}

async fn quote(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<QuoteQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let kwargs = json!({"codes": q.codes});
    super::cached_ok(&state, "api:watchlist", "quote", kwargs, 5, || async {
        let codes = crate::codes::drop_bj_codes(
            q.codes.split(',').map(str::trim).filter(|x| !x.is_empty()),
        );
        if codes.is_empty() {
            return Ok(json!({"quotes": {}}));
        }
        let quotes = fetch_quotes_full(&state.http, &codes).await;
        Ok(json!({"quotes": quotes, "market_status": market_status()}))
    })
    .await
}

async fn list_groups(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let groups = list_groups_impl(&state).await?;
    Ok(success(json!({"groups": groups})))
}

async fn create_group(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<GroupCreateIn>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let name = body.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::bad_request("分组名称不能为空"));
    }
    let gid = create_group_impl(&state, &name).await?;
    Ok(success(json!({"id": gid})))
}

async fn update_group(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(gid): ApiPath<i64>,
    ApiJson(body): ApiJson<GroupUpdateIn>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let mut sets: Vec<&str> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    if let Some(name) = &body.name {
        let name = name.trim();
        if name.is_empty() {
            return Err(AppError::bad_request("分组名称不能为空"));
        }
        sets.push("name = ?");
        binds.push(DbVal::Text(name.to_string()));
    }
    if let Some(sort) = body.sort_order {
        sets.push("sort_order = ?");
        binds.push(DbVal::Int(sort));
    }
    if sets.is_empty() {
        return Err(AppError::not_found("分组不存在或无更新"));
    }
    sets.push("updated_at = ?");
    binds.push(DbVal::Text(now_str()));
    binds.push(DbVal::Int(gid));
    let sql = format!(
        "UPDATE watchlist_group SET {} WHERE id = ?",
        sets.join(", ")
    );
    let n = db::execute(&state.db, &sql, &binds).await?;
    if n == 0 {
        return Err(AppError::not_found("分组不存在或无更新"));
    }
    Ok(success(json!({"ok": true})))
}

async fn delete_group(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(gid): ApiPath<i64>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let mut tx = state.db.begin().await?;
    sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM watchlist_group_item WHERE group_id = ?",
    ))
    .bind(gid)
    .execute(&mut *tx)
    .await?;
    let res = sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM watchlist_group WHERE id = ?",
    ))
    .bind(gid)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if res.rows_affected() == 0 {
        return Err(AppError::not_found("分组不存在"));
    }
    Ok(success(json!({"ok": true})))
}

async fn add_group_item(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(gid): ApiPath<i64>,
    ApiJson(body): ApiJson<GroupItemIn>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let ok = add_to_group(&state, gid, body.watchlist_id).await?;
    Ok(success(json!({"ok": ok})))
}

async fn remove_group_item(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath((gid, wid)): ApiPath<(i64, i64)>,
) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    let n = db::execute(
        &state.db,
        "DELETE FROM watchlist_group_item WHERE group_id = ? AND watchlist_id = ?",
        &[DbVal::Int(gid), DbVal::Int(wid)],
    )
    .await?;
    Ok(success(json!({"ok": n > 0})))
}

// ---------------------------------------------------------------- store
async fn list_all(state: &AppState) -> AppResult<Vec<RowMap>> {
    let cond = crate::codes::non_bj_sql_condition("code");
    db::fetch_all(
        &state.db,
        &format!("SELECT * FROM watchlist WHERE {cond} ORDER BY sort_order, id"),
        &[],
    )
    .await
}

async fn add_one(state: &AppState, code: &str, name: &str, kind: &str) -> AppResult<i64> {
    let now = now_str();
    let add_price = fetch_quotes(&state.http, &[code.to_string()])
        .await
        .get(code)
        .and_then(|q| q.get("price"))
        .and_then(Value::as_f64);
    if let Some(exist) = db::fetch_scalar_i64(
        &state.db,
        "SELECT id FROM watchlist WHERE code = ?",
        &[DbVal::text(code)],
    )
    .await?
    {
        return Ok(exist);
    }
    let max_order = db::fetch_scalar_i64(
        &state.db,
        "SELECT COALESCE(MAX(sort_order), -1) FROM watchlist",
        &[],
    )
    .await?
    .unwrap_or(-1);
    let id = db::insert(
        &state.db,
        "INSERT INTO watchlist (code, name, kind, sort_order, add_price, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        &[
            DbVal::text(code),
            DbVal::text(name),
            DbVal::text(kind),
            DbVal::Int(max_order + 1),
            DbVal::opt_real(add_price),
            DbVal::Text(now.clone()),
            DbVal::Text(now),
        ],
    )
    .await?;
    Ok(id)
}

async fn remove_many(state: &AppState, ids: &[i64]) -> AppResult<u64> {
    let clean: Vec<i64> = ids.iter().copied().filter(|i| *i > 0).collect();
    if clean.is_empty() {
        return Ok(0);
    }
    let ph = vec!["?"; clean.len()].join(",");
    let mut tx = state.db.begin().await?;
    let sql1 = crate::db::dialect_sql(&format!(
        "DELETE FROM watchlist_group_item WHERE watchlist_id IN ({ph})"
    ));
    let sql2 = crate::db::dialect_sql(&format!("DELETE FROM watchlist WHERE id IN ({ph})"));
    let mut q1 = sqlx::query(&sql1);
    let mut q2 = sqlx::query(&sql2);
    for b in &clean {
        q1 = q1.bind(*b);
        q2 = q2.bind(*b);
    }
    q1.execute(&mut *tx).await?;
    let res = q2.execute(&mut *tx).await?;
    let removed = res.rows_affected();
    tx.commit().await?;
    Ok(removed)
}

async fn list_groups_impl(state: &AppState) -> AppResult<Vec<Value>> {
    let groups = db::fetch_all(
        &state.db,
        "SELECT * FROM watchlist_group ORDER BY sort_order, id",
        &[],
    )
    .await?;
    let cond = crate::codes::non_bj_sql_condition("w.code");
    let items = db::fetch_all(
        &state.db,
        &format!(
            "SELECT gi.group_id, gi.watchlist_id, gi.sort_order, w.code, w.name, w.kind, \
             w.sort_order as wl_sort_order FROM watchlist_group_item gi \
             JOIN watchlist w ON w.id = gi.watchlist_id WHERE {cond} \
             ORDER BY gi.group_id, gi.sort_order, gi.id"
        ),
        &[],
    )
    .await?;
    let mut by_gid: std::collections::HashMap<i64, Vec<Value>> = std::collections::HashMap::new();
    for it in items {
        let gid = it.get("group_id").and_then(Value::as_i64).unwrap_or(0);
        by_gid.entry(gid).or_default().push(Value::Object(it));
    }
    Ok(groups
        .into_iter()
        .map(|g| {
            let gid = g.get("id").and_then(Value::as_i64).unwrap_or(0);
            let mut gd = g;
            gd.insert(
                "items".into(),
                Value::Array(by_gid.remove(&gid).unwrap_or_default()),
            );
            Value::Object(gd)
        })
        .collect())
}

async fn create_group_impl(state: &AppState, name: &str) -> AppResult<i64> {
    let now = now_str();
    let max_order = db::fetch_scalar_i64(
        &state.db,
        "SELECT COALESCE(MAX(sort_order), -1) FROM watchlist_group",
        &[],
    )
    .await?
    .unwrap_or(-1);
    db::insert(
        &state.db,
        "INSERT INTO watchlist_group (name, sort_order, created_at, updated_at) VALUES (?, ?, ?, ?)",
        &[DbVal::text(name), DbVal::Int(max_order + 1), DbVal::Text(now.clone()), DbVal::Text(now)],
    )
    .await
}

async fn add_to_group(state: &AppState, gid: i64, wid: i64) -> AppResult<bool> {
    let exist = db::exists(
        &state.db,
        "SELECT 1 FROM watchlist_group_item WHERE group_id = ? AND watchlist_id = ?",
        &[DbVal::Int(gid), DbVal::Int(wid)],
    )
    .await?;
    if exist {
        return Ok(true);
    }
    let max_order = db::fetch_scalar_i64(
        &state.db,
        "SELECT COALESCE(MAX(sort_order), -1) FROM watchlist_group_item WHERE group_id = ?",
        &[DbVal::Int(gid)],
    )
    .await?
    .unwrap_or(-1);
    db::execute(
        &state.db,
        "INSERT INTO watchlist_group_item (group_id, watchlist_id, sort_order, created_at) VALUES (?, ?, ?, ?)",
        &[DbVal::Int(gid), DbVal::Int(wid), DbVal::Int(max_order + 1), DbVal::Text(now_str())],
    )
    .await?;
    Ok(true)
}

async fn import_all(
    state: &AppState,
    groups: &[(String, Vec<(String, String)>)],
    rows: &[(String, String)],
    target_group_id: Option<i64>,
) -> AppResult<Value> {
    let now = now_str();
    let mut order: Vec<String> = Vec::new();
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut invalid: Vec<Value> = Vec::new();

    let take = |code: &str,
                name: &str,
                order: &mut Vec<String>,
                names: &mut std::collections::HashMap<String, String>,
                invalid: &mut Vec<Value>|
     -> Option<String> {
        let code = code.trim().to_string();
        let name = name.trim().to_string();
        if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
            invalid.push(json!({"code": code, "reason": "代码须为 6 位数字"}));
            return None;
        }
        if crate::codes::is_bj_code(&code) {
            invalid.push(json!({"code": code, "reason": "不支持北交所股票（4/8/92 开头）"}));
            return None;
        }
        match names.get_mut(&code) {
            None => {
                names.insert(code.clone(), name);
                order.push(code.clone());
            }
            Some(existing) => {
                if !name.is_empty() && existing.is_empty() {
                    *existing = name;
                }
            }
        }
        Some(code)
    };

    let mut row_codes: Vec<String> = Vec::new();
    let mut norm_groups: Vec<(String, Vec<String>)> = Vec::new();
    for (gname, stocks) in groups {
        let gname = gname.trim().to_string();
        if gname.is_empty() {
            continue;
        }
        let mut codes = Vec::new();
        for (c, n) in stocks {
            if let Some(c) = take(c, n, &mut order, &mut names, &mut invalid) {
                codes.push(c);
            }
        }
        norm_groups.push((gname, codes));
    }
    for (c, n) in rows {
        if let Some(c) = take(c, n, &mut order, &mut names, &mut invalid) {
            row_codes.push(c);
        }
    }

    let prices = if order.is_empty() {
        Map::new()
    } else {
        fetch_quotes(&state.http, &order).await
    };

    let mut tx = state.db.begin().await?;

    // 已存在的 code → id（分批，SQLite IN 参数上限约 999）
    let mut code_ids: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for chunk in order.chunks(400) {
        let ph = vec!["?"; chunk.len()].join(",");
        let sql = crate::db::dialect_sql(&format!(
            "SELECT code, id FROM watchlist WHERE code IN ({ph})"
        ));
        let mut q = sqlx::query(&sql);
        for c in chunk {
            q = q.bind(c);
        }
        for r in q.fetch_all(&mut *tx).await? {
            use sqlx::Row;
            let code: String = r.try_get("code")?;
            let id: i64 = r.try_get("id")?;
            code_ids.insert(code, id);
        }
    }
    let max_order: i64 = sqlx::query_scalar(&crate::db::dialect_sql(
        "SELECT COALESCE(MAX(sort_order), -1) FROM watchlist",
    ))
    .fetch_one(&mut *tx)
    .await?;
    let new_codes: Vec<&String> = order
        .iter()
        .filter(|c| !code_ids.contains_key(*c))
        .collect();
    for (i, c) in new_codes.iter().enumerate() {
        let price = prices
            .get(*c)
            .and_then(|q| q.get("price"))
            .and_then(Value::as_f64);
        sqlx::query(&crate::db::dialect_sql(
            "INSERT INTO watchlist (code, name, kind, sort_order, add_price, created_at, updated_at) \
             VALUES (?, ?, 'stock', ?, ?, ?, ?)",
        ))
        .bind(*c)
        .bind(names.get(*c).cloned().unwrap_or_default())
        .bind(max_order + i as i64 + 1)
        .bind(price)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }
    if !new_codes.is_empty() {
        for chunk in new_codes.chunks(400) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = crate::db::dialect_sql(&format!(
                "SELECT code, id FROM watchlist WHERE code IN ({ph})"
            ));
            let mut q = sqlx::query(&sql);
            for c in chunk {
                q = q.bind(*c);
            }
            for r in q.fetch_all(&mut *tx).await? {
                use sqlx::Row;
                let code: String = r.try_get("code")?;
                let id: i64 = r.try_get("id")?;
                code_ids.insert(code, id);
            }
        }
    }

    let mut group_ids: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for r in sqlx::query(&crate::db::dialect_sql(
        "SELECT id, name FROM watchlist_group",
    ))
    .fetch_all(&mut *tx)
    .await?
    {
        use sqlx::Row;
        group_ids.insert(r.try_get("name")?, r.try_get("id")?);
    }
    let mut gmax: i64 = sqlx::query_scalar(&crate::db::dialect_sql(
        "SELECT COALESCE(MAX(sort_order), -1) FROM watchlist_group",
    ))
    .fetch_one(&mut *tx)
    .await?;
    let mut groups_created = 0usize;
    let mut groups_reused = 0usize;
    for (gname, codes) in &norm_groups {
        let gid = match group_ids.get(gname) {
            Some(g) => {
                groups_reused += 1;
                *g
            }
            None => {
                gmax += 1;
                let insert_sql = crate::db::dialect_sql(
                    "INSERT INTO watchlist_group (name, sort_order, created_at, updated_at) VALUES (?, ?, ?, ?)",
                );
                let gid = if crate::db::dialect() == crate::db::Dialect::Postgres {
                    let qsql = format!("{insert_sql} RETURNING id");
                    sqlx::query_scalar::<_, i64>(&qsql)
                        .bind(gname)
                        .bind(gmax)
                        .bind(&now)
                        .bind(&now)
                        .fetch_one(&mut *tx)
                        .await?
                } else {
                    let res = sqlx::query(&insert_sql)
                        .bind(gname)
                        .bind(gmax)
                        .bind(&now)
                        .bind(&now)
                        .execute(&mut *tx)
                        .await?;
                    res.last_insert_id().unwrap_or(0)
                };
                group_ids.insert(gname.clone(), gid);
                groups_created += 1;
                gid
            }
        };
        let mut cur: i64 = sqlx::query_scalar(&crate::db::dialect_sql(
            "SELECT COALESCE(MAX(sort_order), -1) FROM watchlist_group_item WHERE group_id = ?",
        ))
        .bind(gid)
        .fetch_one(&mut *tx)
        .await?;
        for c in codes {
            let Some(wid) = code_ids.get(c).copied() else {
                continue;
            };
            let exist: Option<i64> = sqlx::query_scalar(&crate::db::dialect_sql(
                "SELECT id FROM watchlist_group_item WHERE group_id = ? AND watchlist_id = ?",
            ))
            .bind(gid)
            .bind(wid)
            .fetch_optional(&mut *tx)
            .await?;
            if exist.is_some() {
                continue;
            }
            cur += 1;
            sqlx::query(&crate::db::dialect_sql(
                "INSERT INTO watchlist_group_item (group_id, watchlist_id, sort_order, created_at) \
                 VALUES (?, ?, ?, ?)",
            ))
            .bind(gid)
            .bind(wid)
            .bind(cur)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }
    }

    if let Some(target) = target_group_id {
        if !row_codes.is_empty() {
            let mut cur: i64 = sqlx::query_scalar(&crate::db::dialect_sql(
                "SELECT COALESCE(MAX(sort_order), -1) FROM watchlist_group_item WHERE group_id = ?",
            ))
            .bind(target)
            .fetch_one(&mut *tx)
            .await?;
            for c in &row_codes {
                let Some(wid) = code_ids.get(c).copied() else {
                    continue;
                };
                let exist: Option<i64> = sqlx::query_scalar(&crate::db::dialect_sql(
                    "SELECT id FROM watchlist_group_item WHERE group_id = ? AND watchlist_id = ?",
                ))
                .bind(target)
                .bind(wid)
                .fetch_optional(&mut *tx)
                .await?;
                if exist.is_some() {
                    continue;
                }
                cur += 1;
                sqlx::query(&crate::db::dialect_sql(
                    "INSERT INTO watchlist_group_item (group_id, watchlist_id, sort_order, created_at) \
                     VALUES (?, ?, ?, ?)",
                ))
                .bind(target)
                .bind(wid)
                .bind(cur)
                .bind(&now)
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    tx.commit().await?;

    Ok(json!({
        "imported": new_codes.len(),
        "skipped": invalid.len(),
        "groups_created": groups_created,
        "groups_reused": groups_reused,
        "invalid": invalid,
    }))
}

// ---------------------------------------------------------------- 区间涨幅 / MA
fn round_to(x: f64, digits: i32) -> f64 {
    // Rust 浮点空求和会得到 -0.0，Python 是 0；归一化避免 JSON 出现 "-0.0"
    let v = crate::modules::common::py_round(x, digits);
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

/// 一次取回日K，同时算 MA 与区间涨幅，返回 (ma, pct)。
async fn kline_recent_ma_pct(state: &AppState, code: &str) -> AppResult<(RowMap, RowMap)> {
    let periods = [5usize, 10, 20, 60];
    let days = [5usize, 10, 30, 60];
    let need = (*periods.iter().max().unwrap_or(&0)).max(days.iter().max().unwrap_or(&0) + 1);
    let closes = crate::store::recent_closes(&state.db, code, need as i64).await?;
    let mut ma = RowMap::new();
    for &n in &periods {
        let v = if closes.len() >= n && n > 0 {
            let s: f64 = crate::modules::strategy::factors::py_sum_f64(
                closes[closes.len() - n..].iter().copied(),
            );
            Some(round_to(s / n as f64, 3))
        } else {
            None
        };
        ma.insert(format!("ma{n}"), v.map(Value::from).unwrap_or(Value::Null));
    }
    let mut pct = RowMap::new();
    let last = closes.last().copied();
    for &n in &days {
        let v = match last {
            Some(last) if closes.len() > n && n > 0 => {
                let prev = closes[closes.len() - 1 - n];
                if prev != 0.0 {
                    Some(round_to((last - prev) / prev * 100.0, 2))
                } else {
                    None
                }
            }
            _ => None,
        };
        pct.insert(
            format!("pct_{n}"),
            v.map(Value::from).unwrap_or(Value::Null),
        );
    }
    Ok((ma, pct))
}

fn factor_sig(series: Option<&crate::adjust::FactorSeries>) -> String {
    match series {
        Some(s) if !s.is_empty() => format!("{}.{:.6}", s.latest_date(), s.latest()),
        _ => "0".to_string(),
    }
}

/// 计算区间涨幅 + MA 值；本地无日K时从腾讯补一段，结果缓存 1 小时。
/// 缓存 key 带复权因子签名：除权后因子更新会自动换 key，避免展示旧前复权区间/均线。
async fn range_data(
    state: &AppState,
    code: &str,
    mut series: Option<&crate::adjust::FactorSeries>,
) -> RowMap {
    let mut key = format!("watchlist:rangedata:{code}:{}", factor_sig(series));
    if let Some(raw) = state.cache.get_string(&key).await {
        if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&raw) {
            return m;
        }
    }
    let (mas, pcts) = kline_recent_ma_pct(state, code).await.unwrap_or_default();
    let mut data = pcts;
    data.extend(mas);
    let all_none = [5, 10, 30, 60].iter().all(|n| {
        data.get(&format!("pct_{n}"))
            .map(Value::is_null)
            .unwrap_or(true)
    });
    if all_none {
        let end = crate::time::now_cn().date_naive();
        let start = end - chrono::Duration::days(180);
        if crate::store::ensure_kline_tx(
            &state.http,
            &state.db,
            state.ths.as_ref(),
            Some(&state.config.tdx),
            code,
            start,
            end,
        )
        .await
        .is_ok()
        {
            if let Ok((mas, pcts)) = kline_recent_ma_pct(state, code).await {
                data = pcts;
                data.extend(mas);
            }
            if let Ok(m) = crate::store::load_factor_series(&state.db, &[code.to_string()]).await {
                series = m.get(code);
                key = format!("watchlist:rangedata:{code}:{}", factor_sig(series));
            }
        } else {
            return data;
        }
    }
    let any_some = [5, 10, 30, 60].iter().any(|n| {
        !data
            .get(&format!("pct_{n}"))
            .map(Value::is_null)
            .unwrap_or(true)
    });
    if any_some {
        if let Ok(raw) = serde_json::to_string(&Value::Object(data.clone())) {
            state.cache.set_string(&key, &raw, 3600).await;
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_matches_expected_shape() {
        assert_eq!(round_to(1.23456, 2), 1.23);
        assert_eq!(round_to(1.23556, 2), 1.24);
        assert_eq!(round_to(10.0 / 3.0, 3), 3.333);
    }
}
