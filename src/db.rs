//! 数据库访问层：异步 SQLite 连接池（sqlx）+ 动态行 → JSON 转换 + 通用 upsert。
//!
//! 原项目使用 SQLAlchemy Core 动态拼 SQL，并把每行转成 dict 返回给上层；
//! 此处保留同等动态语义：查询返回 `serde_json::Map`，字段类型与 SQLite 存储类型一致。
use std::collections::BTreeSet;
use std::str::FromStr;
use std::time::Duration;

use serde_json::{Map, Number, Value};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous,
};
use sqlx::{Column, Row, SqlitePool, TypeInfo, ValueRef};

use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::time;

pub type RowMap = Map<String, Value>;

/// 绑定参数（避免到处写 sqlx 泛型）
#[derive(Debug, Clone)]
pub enum DbVal {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
}

impl DbVal {
    pub fn text(s: impl Into<String>) -> Self {
        DbVal::Text(s.into())
    }
    pub fn int(v: i64) -> Self {
        DbVal::Int(v)
    }
    pub fn real(v: f64) -> Self {
        DbVal::Real(v)
    }
    pub fn opt_text(v: Option<String>) -> Self {
        match v {
            Some(s) => DbVal::Text(s),
            None => DbVal::Null,
        }
    }
    pub fn opt_int(v: Option<i64>) -> Self {
        match v {
            Some(x) => DbVal::Int(x),
            None => DbVal::Null,
        }
    }
    pub fn opt_real(v: Option<f64>) -> Self {
        match v {
            Some(x) => DbVal::Real(x),
            None => DbVal::Null,
        }
    }
    pub fn from_json(v: &Value) -> Self {
        match v {
            Value::Null => DbVal::Null,
            Value::Bool(b) => DbVal::Int(if *b { 1 } else { 0 }),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    DbVal::Int(i)
                } else if let Some(u) = n.as_u64() {
                    DbVal::Int(u as i64)
                } else {
                    DbVal::Real(n.as_f64().unwrap_or(0.0))
                }
            }
            Value::String(s) => DbVal::Text(s.clone()),
            other => DbVal::Text(other.to_string()),
        }
    }
}

impl From<i64> for DbVal {
    fn from(v: i64) -> Self {
        DbVal::Int(v)
    }
}
impl From<i32> for DbVal {
    fn from(v: i32) -> Self {
        DbVal::Int(v as i64)
    }
}
impl From<usize> for DbVal {
    fn from(v: usize) -> Self {
        DbVal::Int(v as i64)
    }
}
impl From<f64> for DbVal {
    fn from(v: f64) -> Self {
        DbVal::Real(v)
    }
}
impl From<&str> for DbVal {
    fn from(v: &str) -> Self {
        DbVal::Text(v.to_string())
    }
}
impl From<String> for DbVal {
    fn from(v: String) -> Self {
        DbVal::Text(v)
    }
}
impl From<&String> for DbVal {
    fn from(v: &String) -> Self {
        DbVal::Text(v.clone())
    }
}
impl From<bool> for DbVal {
    fn from(v: bool) -> Self {
        DbVal::Int(if v { 1 } else { 0 })
    }
}
impl<T: Into<DbVal>> From<Option<T>> for DbVal {
    fn from(v: Option<T>) -> Self {
        match v {
            Some(x) => x.into(),
            None => DbVal::Null,
        }
    }
}

/// 常用简写：`t("x")` / `opt(Some(String))`
pub fn t(s: impl Into<String>) -> DbVal {
    DbVal::text(s)
}
pub fn opt(v: Option<impl Into<DbVal>>) -> DbVal {
    match v {
        Some(x) => x.into(),
        None => DbVal::Null,
    }
}

/// 单行 → JSON Map（与 Python sqlite3/SQLAlchemy dict 的类型语义对齐）
pub fn row_to_map(row: &SqliteRow) -> RowMap {
    let mut map = RowMap::new();
    for (i, col) in row.columns().iter().enumerate() {
        let v = match row.try_get_raw(i) {
            Ok(raw) if raw.is_null() => Value::Null,
            Ok(raw) => {
                let ty = raw.type_info().name().to_ascii_uppercase();
                match ty.as_str() {
                    "INTEGER" | "INT" | "BIGINT" | "SMALLINT" | "BOOLEAN" | "BOOL" => row
                        .try_get::<i64, _>(i)
                        .map(Value::from)
                        .unwrap_or_else(|_| fallback_value(row, i)),
                    "REAL" | "FLOAT" | "DOUBLE" => row
                        .try_get::<f64, _>(i)
                        .map(f64_to_value)
                        .unwrap_or_else(|_| fallback_value(row, i)),
                    "TEXT" | "VARCHAR" | "CHAR" => row
                        .try_get::<String, _>(i)
                        .map(Value::String)
                        .unwrap_or_else(|_| fallback_value(row, i)),
                    "BLOB" => match row.try_get::<Vec<u8>, _>(i) {
                        Ok(b) => Value::String(String::from_utf8_lossy(&b).to_string()),
                        Err(_) => fallback_value(row, i),
                    },
                    _ => fallback_value(row, i),
                }
            }
            _ => Value::Null,
        };
        map.insert(col.name().to_string(), v);
    }
    map
}

fn f64_to_value(f: f64) -> Value {
    if f.is_finite() {
        Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}

fn fallback_value(row: &SqliteRow, i: usize) -> Value {
    if let Ok(s) = row.try_get::<String, _>(i) {
        return Value::String(s);
    }
    if let Ok(n) = row.try_get::<i64, _>(i) {
        return Value::from(n);
    }
    if let Ok(f) = row.try_get::<f64, _>(i) {
        return f64_to_value(f);
    }
    if let Ok(b) = row.try_get::<Vec<u8>, _>(i) {
        return Value::String(String::from_utf8_lossy(&b).to_string());
    }
    Value::Null
}

async fn fetch_all_inner(
    pool: &SqlitePool,
    sql: &str,
    binds: &[DbVal],
) -> AppResult<Vec<SqliteRow>> {
    let mut q = sqlx::query(sql);
    for b in binds {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(*v),
            DbVal::Real(v) => q.bind(*v),
            DbVal::Text(s) => q.bind(s.clone()),
        };
    }
    let rows = q.fetch_all(pool).await?;
    Ok(rows)
}

/// 查询多行 → Vec<Map>
pub async fn fetch_all(pool: &SqlitePool, sql: &str, binds: &[DbVal]) -> AppResult<Vec<RowMap>> {
    let rows = fetch_all_inner(pool, sql, binds).await?;
    Ok(rows.iter().map(row_to_map).collect())
}

/// 查询单行 → Option<Map>
pub async fn fetch_one(pool: &SqlitePool, sql: &str, binds: &[DbVal]) -> AppResult<Option<RowMap>> {
    let rows = fetch_all_inner(pool, sql, binds).await?;
    Ok(rows.first().map(row_to_map))
}

async fn fetch_scalar_raw(
    pool: &SqlitePool,
    sql: &str,
    binds: &[DbVal],
) -> AppResult<Option<Value>> {
    let rows = fetch_all_inner(pool, sql, binds).await?;
    Ok(rows.first().and_then(|r| {
        let row = r;
        // 标量查询只取第一列
        let cols = row.columns();
        if cols.is_empty() {
            return None;
        }
        let map = row_to_map(row);
        cols.first().and_then(|c| map.get(c.name()).cloned())
    }))
}

pub async fn fetch_scalar_str(
    pool: &SqlitePool,
    sql: &str,
    binds: &[DbVal],
) -> AppResult<Option<String>> {
    Ok(fetch_scalar_raw(pool, sql, binds)
        .await?
        .and_then(|v| match v {
            Value::String(s) => Some(s),
            Value::Null => None,
            other => Some(other.to_string()),
        }))
}

pub async fn fetch_scalar_i64(
    pool: &SqlitePool,
    sql: &str,
    binds: &[DbVal],
) -> AppResult<Option<i64>> {
    Ok(fetch_scalar_raw(pool, sql, binds)
        .await?
        .and_then(|v| match v {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
            Value::String(s) => s.parse().ok(),
            Value::Bool(b) => Some(if b { 1 } else { 0 }),
            _ => None,
        }))
}

pub async fn fetch_scalar_f64(
    pool: &SqlitePool,
    sql: &str,
    binds: &[DbVal],
) -> AppResult<Option<f64>> {
    Ok(fetch_scalar_raw(pool, sql, binds)
        .await?
        .and_then(|v| match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }))
}

pub async fn count(pool: &SqlitePool, sql: &str, binds: &[DbVal]) -> AppResult<i64> {
    Ok(fetch_scalar_i64(pool, sql, binds).await?.unwrap_or(0))
}

pub async fn exists(pool: &SqlitePool, sql: &str, binds: &[DbVal]) -> AppResult<bool> {
    Ok(fetch_scalar_raw(pool, sql, binds).await?.is_some())
}

/// 执行写语句，返回影响行数
pub async fn execute(pool: &SqlitePool, sql: &str, binds: &[DbVal]) -> AppResult<u64> {
    let mut q = sqlx::query(sql);
    for b in binds {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(*v),
            DbVal::Real(v) => q.bind(*v),
            DbVal::Text(s) => q.bind(s.clone()),
        };
    }
    let res = q.execute(pool).await?;
    Ok(res.rows_affected())
}

/// 执行 INSERT 并返回 last_insert_rowid
pub async fn insert(pool: &SqlitePool, sql: &str, binds: &[DbVal]) -> AppResult<i64> {
    let mut q = sqlx::query(sql);
    for b in binds {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(*v),
            DbVal::Real(v) => q.bind(*v),
            DbVal::Text(s) => q.bind(s.clone()),
        };
    }
    let res = q.execute(pool).await?;
    Ok(res.last_insert_rowid())
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn validate_ident(s: &str) -> AppResult<()> {
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(AppError::Other(format!("非法标识符: {s}")));
    }
    Ok(())
}

fn row_binds(row: &RowMap) -> Vec<DbVal> {
    row.values().map(DbVal::from_json).collect()
}

/// 通用单行 upsert（与 Python `db.upsert(conn, table, values)` 等价）
///
/// `conflict_keys` 为空时按主键冲突规则（SQLite ON CONFLICT 需要显式冲突列，
/// 所以调用方必须传主键列名）。
pub async fn upsert_row(
    pool: &SqlitePool,
    table: &str,
    row: &RowMap,
    conflict_keys: &[&str],
) -> AppResult<()> {
    validate_ident(table)?;
    if row.is_empty() {
        return Ok(());
    }
    let cols: Vec<&String> = row.keys().collect();
    for c in &cols {
        validate_ident(c)?;
    }
    for k in conflict_keys {
        validate_ident(k)?;
    }
    let col_list = cols
        .iter()
        .map(|c| quote_ident(c))
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = vec!["?"; cols.len()].join(", ");
    let set_cols: Vec<&String> = cols
        .iter()
        .filter(|c| !conflict_keys.contains(&c.as_str()))
        .copied()
        .collect();
    let sql = if set_cols.is_empty() {
        format!(
            "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT({}) DO NOTHING",
            quote_ident(table),
            col_list,
            placeholders,
            conflict_keys
                .iter()
                .map(|k| quote_ident(k))
                .collect::<Vec<_>>()
                .join(", ")
        )
    } else {
        let set_list = set_cols
            .iter()
            .map(|c| format!("{q} = excluded.{q}", q = quote_ident(c)))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT({}) DO UPDATE SET {}",
            quote_ident(table),
            col_list,
            placeholders,
            conflict_keys
                .iter()
                .map(|k| quote_ident(k))
                .collect::<Vec<_>>()
                .join(", "),
            set_list
        )
    };
    execute(pool, &sql, &row_binds(row)).await?;
    Ok(())
}

/// 批量 upsert（单事务；任一行失败整体回滚）
pub async fn upsert_many(
    pool: &SqlitePool,
    table: &str,
    rows: &[RowMap],
    conflict_keys: &[&str],
) -> AppResult<usize> {
    if rows.is_empty() {
        return Ok(0);
    }
    // 预校验并生成单条语句（行内列集合不一致时按各自列执行）
    let mut tx = pool.begin().await?;
    for row in rows {
        // 在事务内逐行执行：保持与 Python 异常回滚语义一致
        upsert_row_tx(&mut tx, table, row, conflict_keys).await?;
    }
    tx.commit().await?;
    Ok(rows.len())
}

async fn upsert_row_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    table: &str,
    row: &RowMap,
    conflict_keys: &[&str],
) -> AppResult<()> {
    validate_ident(table)?;
    if row.is_empty() {
        return Ok(());
    }
    let cols: Vec<&String> = row.keys().collect();
    for c in &cols {
        validate_ident(c)?;
    }
    for k in conflict_keys {
        validate_ident(k)?;
    }
    let col_list = cols
        .iter()
        .map(|c| quote_ident(c))
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = vec!["?"; cols.len()].join(", ");
    let set_cols: Vec<&String> = cols
        .iter()
        .filter(|c| !conflict_keys.contains(&c.as_str()))
        .copied()
        .collect();
    let sql = if set_cols.is_empty() {
        format!(
            "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT({}) DO NOTHING",
            quote_ident(table),
            col_list,
            placeholders,
            conflict_keys
                .iter()
                .map(|k| quote_ident(k))
                .collect::<Vec<_>>()
                .join(", ")
        )
    } else {
        let set_list = set_cols
            .iter()
            .map(|c| format!("{q} = excluded.{q}", q = quote_ident(c)))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT({}) DO UPDATE SET {}",
            quote_ident(table),
            col_list,
            placeholders,
            conflict_keys
                .iter()
                .map(|k| quote_ident(k))
                .collect::<Vec<_>>()
                .join(", "),
            set_list
        )
    };
    let mut q = sqlx::query(&sql);
    for b in row_binds(row) {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(v),
            DbVal::Real(v) => q.bind(v),
            DbVal::Text(s) => q.bind(s),
        };
    }
    q.execute(&mut **tx).await?;
    Ok(())
}

/// 便捷 JSON 转换：Value/Object → RowMap
pub fn to_row_map(v: &Value) -> RowMap {
    v.as_object().cloned().unwrap_or_default()
}

pub fn json_map(entries: impl IntoIterator<Item = (impl Into<String>, Value)>) -> RowMap {
    entries.into_iter().map(|(k, v)| (k.into(), v)).collect()
}

pub fn obj_to_value(m: &RowMap) -> Value {
    Value::Object(m.clone())
}

// ---------------------------------------------------------------- Meta 快捷函数
pub async fn get_meta(pool: &SqlitePool, key: &str) -> AppResult<Option<String>> {
    fetch_scalar_str(pool, "SELECT value FROM meta WHERE key = ?", &[t(key)]).await
}

pub async fn set_meta(pool: &SqlitePool, key: &str, value: &str) -> AppResult<()> {
    execute(
        pool,
        "INSERT INTO meta (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        &[t(key), t(value)],
    )
    .await?;
    Ok(())
}

pub async fn del_meta(pool: &SqlitePool, key: &str) -> AppResult<()> {
    execute(pool, "DELETE FROM meta WHERE key = ?", &[t(key)]).await?;
    Ok(())
}

/// 与原 store.set_fetch_meta 一致：key = `fetch:{kind}:{date}`，值为当前 ISO 时间
pub async fn set_fetch_meta(pool: &SqlitePool, date_: &str, kind: &str) -> AppResult<()> {
    let key = format!("fetch:{kind}:{date_}");
    set_meta(pool, &key, &time::now_iso_secs()).await
}

pub async fn get_fetch_meta(
    pool: &SqlitePool,
    date_: &str,
    kind: &str,
) -> AppResult<Option<String>> {
    let key = format!("fetch:{kind}:{date_}");
    get_meta(pool, &key).await
}

// ---------------------------------------------------------------- 连接池初始化
fn mem_available_mb() -> u64 {
    if let Ok(s) = std::fs::read_to_string("/proc/meminfo") {
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("MemAvailable:") {
                if let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|x| x.parse::<u64>().ok())
                {
                    return kb / 1024;
                }
            }
        }
    }
    u64::MAX // 非 Linux / 不可读：按大内存档
}

fn sqlite_path_from_url(url: &str, cfg: &Config) -> Result<std::path::PathBuf, AppError> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("sqlite:") {
        return Err(AppError::Other(format!(
            "仅支持 SQLite（STOCK_DATABASE_URL={url}）；请使用 sqlite:/// 路径"
        )));
    }
    let rest = &url["sqlite:".len()..];
    let rest = rest.split('?').next().unwrap_or(rest);
    let path = if let Some(r) = rest.strip_prefix("///") {
        r.to_string()
    } else if let Some(r) = rest.strip_prefix("//") {
        r.to_string()
    } else {
        rest.to_string()
    };
    if path.is_empty() || path == ":memory:" {
        return Ok(cfg.db_path.clone());
    }
    let p = std::path::PathBuf::from(path);
    if p.is_absolute() {
        Ok(p)
    } else {
        Ok(cfg.data_dir.join(p))
    }
}

pub async fn init_db(cfg: &Config) -> Result<SqlitePool, AppError> {
    let path = sqlite_path_from_url(&cfg.database_url, cfg)?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let small = mem_available_mb() < 2048;
    let (cache_kb, mmap_bytes) = if small {
        (-16000, 67108864u64)
    } else {
        (-64000, 268435456u64)
    };
    let opts = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_secs(30))
        .pragma("cache_size", cache_kb.to_string())
        .pragma("mmap_size", mmap_bytes.to_string());
    // from_str 也可用：SqliteConnectOptions::from_str(&cfg.database_url)
    let _ = SqliteConnectOptions::from_str(&cfg.database_url);

    let pool = SqlitePoolOptions::new()
        .max_connections(if small { 8 } else { 15 })
        .acquire_timeout(Duration::from_secs(30))
        .max_lifetime(Duration::from_secs(3600))
        .idle_timeout(Duration::from_secs(600))
        .connect_with(opts)
        .await?;

    // 幂等建表/索引（新库全量初始化；存量库不受影响）
    sqlx::raw_sql(include_str!("../migrations/001_schema.sql"))
        .execute(&pool)
        .await?;

    Ok(pool)
}

/// 与 Python db.kline_stats 类似的物化缓存由调用方按需处理；
/// 这里提供按年汇总重算（与原 store.refresh_kline_year_stat 等价）。
pub async fn refresh_kline_year_stat(pool: &SqlitePool) -> AppResult<(usize, usize)> {
    let rows = fetch_all(
        pool,
        "SELECT substr(date, 1, 4) AS yr, COUNT(DISTINCT date) AS dates, \
         COUNT(DISTINCT code) AS codes, COUNT(*) AS rows \
         FROM daily_kline GROUP BY substr(date, 1, 4)",
        &[],
    )
    .await?;
    let now = time::now_iso_secs();
    let mut years = BTreeSet::new();
    let mut tx = pool.begin().await?;
    for r in &rows {
        let yr = r
            .get("yr")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if yr.is_empty() {
            continue;
        }
        years.insert(yr.clone());
        let dates = r.get("dates").and_then(|v| v.as_i64()).unwrap_or(0);
        let codes = r.get("codes").and_then(|v| v.as_i64()).unwrap_or(0);
        let cnt = r.get("rows").and_then(|v| v.as_i64()).unwrap_or(0);
        sqlx::query("INSERT INTO kline_year_stat (year, dates, codes, rows, refreshed_at) VALUES (?, ?, ?, ?, ?) \
                     ON CONFLICT(year) DO UPDATE SET dates=excluded.dates, codes=excluded.codes, rows=excluded.rows, refreshed_at=excluded.refreshed_at")
            .bind(&yr).bind(dates).bind(codes).bind(cnt).bind(&now)
            .execute(&mut *tx)
            .await?;
    }
    // 删除已不存在的年份
    let existing = fetch_all(pool, "SELECT year FROM kline_year_stat", &[]).await?;
    for r in existing {
        let y = r
            .get("year")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !y.is_empty() && !years.contains(&y) {
            sqlx::query("DELETE FROM kline_year_stat WHERE year = ?")
                .bind(&y)
                .execute(&mut *tx)
                .await?;
        }
    }
    // 按年每票行数
    sqlx::query("DELETE FROM kline_year_code_cnt")
        .execute(&mut *tx)
        .await?;
    let code_rows = fetch_all(
        pool,
        "SELECT substr(date, 1, 4) AS yr, code, COUNT(*) AS cnt FROM daily_kline GROUP BY substr(date,1,4), code",
        &[],
    )
    .await?;
    let mut code_years = 0usize;
    for r in &code_rows {
        let yr = r.get("yr").and_then(|v| v.as_str()).unwrap_or("");
        let code = r.get("code").and_then(|v| v.as_str()).unwrap_or("");
        let cnt = r.get("cnt").and_then(|v| v.as_i64()).unwrap_or(0);
        if yr.is_empty() || code.is_empty() {
            continue;
        }
        sqlx::query(
            "INSERT INTO kline_year_code_cnt (year, code, cnt) VALUES (?, ?, ?) \
                     ON CONFLICT(year, code) DO UPDATE SET cnt=excluded.cnt",
        )
        .bind(yr)
        .bind(code)
        .bind(cnt)
        .execute(&mut *tx)
        .await?;
        code_years += 1;
    }
    tx.commit().await?;
    Ok((years.len(), code_years))
}
