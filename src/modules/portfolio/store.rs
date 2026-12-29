//! 组合相关 SQL（对齐 `app/data/store.py` 的 portfolio 段）。
use crate::codes::{drop_bj_rows, is_bj_code, BJ_REJECT};
use crate::db::{self, DbVal, RowMap};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::time::now_cn;

fn iso_now() -> String {
    now_cn().format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// 股票池模糊搜索：代码前缀 / 名称包含。
pub async fn search_stock_list(state: &AppState, q: &str, limit: i64) -> AppResult<Vec<RowMap>> {
    let cond = crate::codes::non_bj_sql_condition("code");
    let rows = db::fetch_all(
        &state.db,
        &format!(
            "SELECT code, name FROM stock_list WHERE (code LIKE ? OR name LIKE ?) AND {cond} ORDER BY code LIMIT ?"
        ),
        &[
            DbVal::Text(format!("{q}%")),
            DbVal::Text(format!("%{q}%")),
            DbVal::Int(limit),
        ],
    )
    .await?;
    Ok(drop_bj_rows(rows, &["code"]))
}

pub async fn create_portfolio(state: &AppState, name: &str, capital: f64) -> AppResult<i64> {
    let now = iso_now();
    db::insert(
        &state.db,
        "INSERT INTO portfolio (name, capital, cash, realized, status, created_at, updated_at) \
         VALUES (?, ?, ?, 0, 'active', ?, ?)",
        &[
            DbVal::text(name),
            DbVal::Real(capital),
            DbVal::Real(capital),
            DbVal::Text(now.clone()),
            DbVal::Text(now),
        ],
    )
    .await
}

pub async fn get_portfolio(state: &AppState, pid: i64) -> AppResult<Option<RowMap>> {
    db::fetch_one(
        &state.db,
        "SELECT * FROM portfolio WHERE id = ?",
        &[DbVal::Int(pid)],
    )
    .await
}

pub async fn list_portfolios(state: &AppState, limit: i64, offset: i64) -> AppResult<Vec<RowMap>> {
    let base = "SELECT * FROM portfolio ORDER BY id DESC";
    if limit > 0 {
        db::fetch_all(
            &state.db,
            &format!("{base} LIMIT ? OFFSET ?"),
            &[DbVal::Int(limit), DbVal::Int(offset)],
        )
        .await
    } else {
        db::fetch_all(&state.db, base, &[]).await
    }
}

pub async fn count_portfolios(state: &AppState) -> AppResult<i64> {
    db::count(&state.db, "SELECT COUNT(*) FROM portfolio", &[]).await
}

/// 只更新白名单列（name/cash/realized），并刷新 `updated_at`。
pub async fn update_portfolio(
    state: &AppState,
    pid: i64,
    fields: &[(&str, DbVal)],
) -> AppResult<()> {
    const ALLOWED: [&str; 3] = ["name", "cash", "realized"];
    let mut sets: Vec<String> = Vec::new();
    let mut binds: Vec<DbVal> = Vec::new();
    for (k, v) in fields {
        if !ALLOWED.contains(k) {
            continue;
        }
        sets.push(format!("{k} = ?"));
        binds.push(v.clone());
    }
    if sets.is_empty() {
        return Ok(());
    }
    sets.push("updated_at = ?".to_string());
    binds.push(DbVal::Text(iso_now()));
    binds.push(DbVal::Int(pid));
    db::execute(
        &state.db,
        &format!("UPDATE portfolio SET {} WHERE id = ?", sets.join(", ")),
        &binds,
    )
    .await?;
    Ok(())
}

pub async fn delete_portfolio(state: &AppState, pid: i64) -> AppResult<u64> {
    let mut tx = state.db.begin().await?;
    sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM portfolio_position WHERE portfolio_id = ?",
    ))
    .bind(pid)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM portfolio_trade WHERE portfolio_id = ?",
    ))
    .bind(pid)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM portfolio_nav WHERE portfolio_id = ?",
    ))
    .bind(pid)
    .execute(&mut *tx)
    .await?;
    let res = sqlx::query(&crate::db::dialect_sql(
        "DELETE FROM portfolio WHERE id = ?",
    ))
    .bind(pid)
    .execute(&mut *tx)
    .await?;
    let n = res.rows_affected();
    tx.commit().await?;
    Ok(n)
}

pub async fn get_positions(state: &AppState, pid: i64) -> AppResult<Vec<RowMap>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT * FROM portfolio_position WHERE portfolio_id = ? ORDER BY id",
        &[DbVal::Int(pid)],
    )
    .await?;
    Ok(drop_bj_rows(rows, &["code"]))
}

#[allow(clippy::too_many_arguments)]
pub async fn upsert_position(
    state: &AppState,
    pid: i64,
    code: &str,
    name: &str,
    kind: &str,
    shares: i64,
    avg_cost: f64,
    frac_shares: f64,
) -> AppResult<()> {
    if is_bj_code(code) {
        return Err(AppError::bad_request(BJ_REJECT));
    }
    let mut row = RowMap::new();
    row.insert("portfolio_id".into(), pid.into());
    row.insert("code".into(), code.into());
    row.insert("name".into(), name.into());
    row.insert("kind".into(), kind.into());
    row.insert("shares".into(), shares.into());
    row.insert("avg_cost".into(), avg_cost.into());
    row.insert("frac_shares".into(), frac_shares.into());
    db::upsert_row(
        &state.db,
        "portfolio_position",
        &row,
        &["portfolio_id", "code"],
    )
    .await
}

pub async fn set_position_price(
    state: &AppState,
    pid: i64,
    code: &str,
    price: Option<f64>,
    date: Option<&str>,
) -> AppResult<()> {
    db::execute(
        &state.db,
        "UPDATE portfolio_position SET last_price = ?, last_date = ? WHERE portfolio_id = ? AND code = ?",
        &[
            DbVal::opt_real(price),
            DbVal::opt_text(date.map(str::to_string)),
            DbVal::Int(pid),
            DbVal::text(code),
        ],
    )
    .await?;
    Ok(())
}

pub async fn remove_position(state: &AppState, pid: i64, code: &str) -> AppResult<()> {
    db::execute(
        &state.db,
        "DELETE FROM portfolio_position WHERE portfolio_id = ? AND code = ?",
        &[DbVal::Int(pid), DbVal::text(code)],
    )
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn add_trade(
    state: &AppState,
    pid: i64,
    code: &str,
    name: &str,
    side: &str,
    date: &str,
    price: f64,
    shares: i64,
    amount: f64,
    fee: f64,
    pnl: Option<f64>,
) -> AppResult<()> {
    if is_bj_code(code) {
        return Err(AppError::bad_request(BJ_REJECT));
    }
    db::execute(
        &state.db,
        "INSERT INTO portfolio_trade (portfolio_id, code, name, side, date, price, shares, amount, fee, pnl, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            DbVal::Int(pid),
            DbVal::text(code),
            DbVal::text(name),
            DbVal::text(side),
            DbVal::text(date),
            DbVal::Real(price),
            DbVal::Int(shares),
            DbVal::Real(amount),
            DbVal::Real(fee),
            DbVal::opt_real(pnl),
            DbVal::Text(iso_now()),
        ],
    )
    .await?;
    Ok(())
}

pub async fn get_trades(state: &AppState, pid: i64) -> AppResult<Vec<RowMap>> {
    let rows = db::fetch_all(
        &state.db,
        "SELECT * FROM portfolio_trade WHERE portfolio_id = ? ORDER BY id ASC",
        &[DbVal::Int(pid)],
    )
    .await?;
    Ok(drop_bj_rows(rows, &["code"]))
}

pub async fn save_nav(
    state: &AppState,
    pid: i64,
    date: &str,
    nav: f64,
    cash: f64,
    position_value: f64,
) -> AppResult<()> {
    let mut row = RowMap::new();
    row.insert("portfolio_id".into(), pid.into());
    row.insert("date".into(), date.into());
    row.insert("nav".into(), nav.into());
    row.insert("cash".into(), cash.into());
    row.insert("position_value".into(), position_value.into());
    db::upsert_row(&state.db, "portfolio_nav", &row, &["portfolio_id", "date"]).await
}

pub async fn get_nav(state: &AppState, pid: i64) -> AppResult<Vec<RowMap>> {
    db::fetch_all(
        &state.db,
        "SELECT * FROM portfolio_nav WHERE portfolio_id = ? ORDER BY date ASC",
        &[DbVal::Int(pid)],
    )
    .await
}
