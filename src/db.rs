//! 数据库访问层：多方言连接池（SQLite / MySQL / PostgreSQL，基于 sqlx `Any`）+ 动态行 → JSON 转换 + 通用 upsert。
//!
//! 原项目使用 SQLAlchemy Core 动态拼 SQL，并把每行转成 dict 返回给上层；
//! 此处保留同等动态语义：查询返回 `serde_json::Map`。
//!
//! 方言适配集中在两处：
//! 1. 启动时按 `STOCK_DATABASE_URL` 选择 DDL（`migrations/001_schema*.sql`）与连接池；
//! 2. `dialect_sql()` 在语句执行前做轻量重写：
//!    - PostgreSQL：`?` 占位符 → `$1..$n`；`SUM/AVG` 包 `CAST(... AS DOUBLE PRECISION)`
//!      （PG 对 bigint 的 SUM 返回 NUMERIC，sqlx Any 不支持 NUMERIC）；`ROUND(x, n)` → 先转 NUMERIC 再转回 double；
//!    - MySQL：`SUM/AVG` 包 `CAST(... AS DOUBLE)`（MySQL 对整型 SUM 返回 DECIMAL，sqlx Any 不支持 DECIMAL）；
//!    - SQLite：保持原样（动态类型，SUM/AVG 返回 INTEGER/REAL）。
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use serde_json::{Map, Number, Value};
use sqlx::any::{Any, AnyPoolOptions, AnyRow, AnyTypeInfoKind, AnyValueRef};
use sqlx::{AnyPool, Column, Row, ValueRef};

use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::time;

pub type RowMap = Map<String, Value>;
pub type DbPool = AnyPool;

// ---------------------------------------------------------------- 数据库方言

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dialect {
    Sqlite,
    MySql,
    Postgres,
}

static DIALECT: RwLock<Dialect> = RwLock::new(Dialect::Sqlite);

/// 当前进程使用的数据库方言（由 `init_db` 根据连接串设置）。
pub fn dialect() -> Dialect {
    *DIALECT.read().unwrap_or_else(|e| e.into_inner())
}

/// 设置当前方言（主要供测试使用）。
pub fn set_dialect(d: Dialect) {
    *DIALECT.write().unwrap_or_else(|e| e.into_inner()) = d;
}

/// 根据连接串判断数据库方言（兼容 Python SQLAlchemy 风格的 `+driver` 写法）。
pub fn dialect_of_url(url: &str) -> Result<Dialect, AppError> {
    let u = url.trim().to_ascii_lowercase();
    let scheme = u.split_once("://").map(|(s, _)| s).unwrap_or(&u);
    let base = scheme.split('+').next().unwrap_or(scheme);
    if base == "sqlite" {
        Ok(Dialect::Sqlite)
    } else if base == "mysql" || base == "mariadb" {
        Ok(Dialect::MySql)
    } else if base == "postgres" || base == "postgresql" {
        Ok(Dialect::Postgres)
    } else {
        Err(AppError::Other(format!(
            "仅支持 sqlite / mysql / postgresql 数据库（STOCK_DATABASE_URL={url}）"
        )))
    }
}

/// 规范化为 sqlx Any 可解析的连接串：
/// - 去掉 SQLAlchemy 的 `+driver`（如 `mysql+mysqlconnector` / `postgresql+psycopg2`）
/// - `postgresql://` → `postgres://`，`mariadb://` → `mysql://`
pub fn normalize_url(url: &str) -> String {
    let raw = url.trim().trim_end_matches(';');
    let Some((scheme, rest)) = raw.split_once("://") else {
        return raw.to_string();
    };
    let base = scheme.split('+').next().unwrap_or(scheme);
    let canonical = match base.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" => "postgres",
        "mysql" | "mariadb" => "mysql",
        "sqlite" => "sqlite",
        _ => return raw.to_string(),
    };
    format!("{canonical}://{rest}")
}

/// 方言名称（对齐 Python `db.dialect_name()` 的返回值）。
pub fn dialect_name(d: Dialect) -> &'static str {
    match d {
        Dialect::Sqlite => "sqlite",
        Dialect::MySql => "mysql",
        Dialect::Postgres => "postgresql",
    }
}

/// 按方言引用标识符：MySQL 用反引号，SQLite / PostgreSQL 用双引号。
pub fn quote_ident_for(d: Dialect, name: &str) -> String {
    match d {
        Dialect::MySql => format!("`{}`", name.replace('`', "``")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// 当前方言下的标识符引用（用于 ORDER BY 等保留字列，如 `rank`/`rows`）。
pub fn ident(name: &str) -> String {
    quote_ident_for(dialect(), name)
}

// ---------------------------------------------------------------- SQL 方言重写

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// 从 `open_idx`（指向 `(`）开始寻找匹配的 `)`，跳过单引号字符串。返回 `)` 的下标。
fn find_matching_paren(chars: &[char], open_idx: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open_idx;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
        } else if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// 把 SQL 中的 `SUM(...)` / `AVG(...)` 包成 `CAST(<call> AS <cast_type>)`。
///
/// PostgreSQL 对 bigint 的 SUM/AVG 返回 NUMERIC、MySQL 对整型的 SUM/AVG 返回 DECIMAL，
/// 而 sqlx Any 驱动不支持 NUMERIC/DECIMAL 列类型；统一转成浮点后行为与 SQLite 一致。
pub fn wrap_aggregates(sql: &str, cast_type: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len() + 32);
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            // 原样复制字符串字面量
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.extend(&chars[start..i]);
            continue;
        }
        if c.is_ascii_alphabetic() {
            // 读取完整标识符
            let start = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let upper = word.to_ascii_uppercase();
            let prev_is_ident = start > 0 && is_ident_char(chars[start - 1]);
            if !prev_is_ident && (upper == "SUM" || upper == "AVG") {
                // 允许函数名与 '(' 之间有空白
                let mut j = i;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if chars.get(j) == Some(&'(') {
                    if let Some(close) = find_matching_paren(&chars, j) {
                        let args: String = chars[j + 1..close].iter().collect();
                        let rewritten_args = wrap_aggregates(&args, cast_type);
                        out.push_str(&format!("CAST({word}({rewritten_args}) AS {cast_type})"));
                        i = close + 1;
                        continue;
                    }
                }
            }
            out.extend(&chars[start..i]);
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// PostgreSQL 没有 `ROUND(double precision, integer)`；把 `ROUND(expr, n)` 改写为
/// `CAST(ROUND(CAST(expr AS NUMERIC), n) AS DOUBLE PRECISION)`。
pub fn rewrite_pg_round(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len() + 32);
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.extend(&chars[start..i]);
            continue;
        }
        if c.is_ascii_alphabetic() {
            let start = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let prev_is_ident = start > 0 && is_ident_char(chars[start - 1]);
            if !prev_is_ident && word.eq_ignore_ascii_case("ROUND") {
                let mut j = i;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if chars.get(j) == Some(&'(') {
                    if let Some(close) = find_matching_paren(&chars, j) {
                        let args: String = chars[j + 1..close].iter().collect();
                        // 在顶层逗号处拆分参数
                        let ac: Vec<char> = args.chars().collect();
                        let mut depth = 0i32;
                        let mut split: Option<usize> = None;
                        let mut k = 0usize;
                        while k < ac.len() {
                            match ac[k] {
                                '\'' => {
                                    k += 1;
                                    while k < ac.len() {
                                        if ac[k] == '\'' {
                                            if ac.get(k + 1) == Some(&'\'') {
                                                k += 2;
                                                continue;
                                            }
                                            break;
                                        }
                                        k += 1;
                                    }
                                }
                                '(' => depth += 1,
                                ')' => depth -= 1,
                                ',' if depth == 0 => {
                                    split = Some(k);
                                    break;
                                }
                                _ => {}
                            }
                            k += 1;
                        }
                        if let Some(pos) = split {
                            let expr: String = ac[..pos].iter().collect();
                            let digits: String = ac[pos + 1..].iter().collect();
                            let digits = digits.trim();
                            if !digits.is_empty() && digits.chars().all(|ch| ch.is_ascii_digit()) {
                                let expr = expr.trim();
                                let expr = rewrite_pg_round(expr);
                                out.push_str(&format!(
                                    "CAST(ROUND(CAST({expr} AS NUMERIC), {digits}) AS DOUBLE PRECISION)"
                                ));
                                i = close + 1;
                                continue;
                            }
                        }
                    }
                }
            }
            out.extend(&chars[start..i]);
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// 把 `?` 占位符替换为 PostgreSQL 的 `$1, $2, ...`（跳过单引号字符串字面量）。
pub fn placeholders_to_postgres(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut i = 0usize;
    let mut n = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.extend(&chars[start..i]);
            continue;
        }
        if c == '?' {
            n += 1;
            out.push_str(&format!("${n}"));
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// MySQL 8 中 `rank` / `rows` 是保留字；查询文本里作为标识符出现时补反引号。
pub fn mysql_quote_keywords(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' || c == '`' {
            let quote = c;
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == quote {
                    if quote == '\'' && chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.extend(&chars[start..i]);
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let lower = word.to_ascii_lowercase();
            // 仅当是独立单词（前面不是 `.` 或标识符）时加引号
            let prev = if start > 0 { chars[start - 1] } else { ' ' };
            if (lower == "rank" || lower == "rows") && !is_ident_char(prev) && prev != '.' {
                out.push('`');
                out.push_str(&word);
                out.push('`');
            } else {
                out.extend(&chars[start..i]);
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// 拼接 SQL 片段（SQLite / PG 用 `||`，MySQL 用 `CONCAT`）。
pub fn concat_sql(parts: &[&str]) -> String {
    if dialect() == Dialect::MySql {
        format!("CONCAT({})", parts.join(", "))
    } else {
        parts.join(" || ")
    }
}

/// 按指定方言重写 SQL。
pub fn dialect_sql_for(d: Dialect, sql: &str) -> String {
    match d {
        Dialect::Sqlite => sql.to_string(),
        Dialect::MySql => mysql_quote_keywords(&wrap_aggregates(sql, "DOUBLE")),
        Dialect::Postgres => {
            let s = wrap_aggregates(sql, "DOUBLE PRECISION");
            let s = rewrite_pg_round(&s);
            placeholders_to_postgres(&s)
        }
    }
}

/// 按当前方言重写 SQL。
pub fn dialect_sql(sql: &str) -> String {
    dialect_sql_for(dialect(), sql)
}

// ---------------------------------------------------------------- 绑定参数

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

// ------------------------------------------------------------- 动态行 → JSON

fn f64_to_value(f: f64) -> Value {
    if f.is_finite() {
        Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}

fn decode_any_value(row: &AnyRow, i: usize) -> Value {
    let raw: AnyValueRef<'_> = match row.try_get_raw(i) {
        Ok(raw) => raw,
        Err(_) => return Value::Null,
    };
    if raw.is_null() {
        return Value::Null;
    }
    match raw.type_info().kind() {
        AnyTypeInfoKind::Null => Value::Null,
        AnyTypeInfoKind::Bool => match row.try_get::<bool, _>(i) {
            Ok(b) => Value::from(if b { 1 } else { 0 }),
            Err(_) => fallback_value(row, i),
        },
        AnyTypeInfoKind::SmallInt | AnyTypeInfoKind::Integer | AnyTypeInfoKind::BigInt => {
            match row.try_get::<i64, _>(i) {
                Ok(v) => Value::from(v),
                Err(_) => fallback_value(row, i),
            }
        }
        AnyTypeInfoKind::Real | AnyTypeInfoKind::Double => match row.try_get::<f64, _>(i) {
            Ok(v) => f64_to_value(v),
            Err(_) => fallback_value(row, i),
        },
        AnyTypeInfoKind::Text => match row.try_get::<String, _>(i) {
            Ok(s) => Value::String(s),
            Err(_) => fallback_value(row, i),
        },
        AnyTypeInfoKind::Blob => match row.try_get::<Vec<u8>, _>(i) {
            Ok(b) => Value::String(String::from_utf8_lossy(&b).to_string()),
            Err(_) => fallback_value(row, i),
        },
    }
}

/// 单行 → JSON Map（与 Python dict 的类型语义对齐：整数 / 浮点 / 字符串 / NULL）
pub fn row_to_map(row: &AnyRow) -> RowMap {
    let mut map = RowMap::new();
    for (i, col) in row.columns().iter().enumerate() {
        map.insert(col.name().to_string(), decode_any_value(row, i));
    }
    map
}

/// 单行 → 按列顺序排列的 `(列名, DbVal)`（逻辑备份导出用）。
pub fn row_columns_values(row: &AnyRow) -> (Vec<String>, Vec<DbVal>) {
    let mut cols = Vec::with_capacity(row.columns().len());
    let mut vals = Vec::with_capacity(row.columns().len());
    for (i, col) in row.columns().iter().enumerate() {
        cols.push(col.name().to_string());
        let v = match decode_any_value(row, i) {
            Value::Null => DbVal::Null,
            Value::Bool(b) => DbVal::Int(if b { 1 } else { 0 }),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    DbVal::Int(i)
                } else {
                    DbVal::Real(n.as_f64().unwrap_or(0.0))
                }
            }
            Value::String(s) => DbVal::Text(s),
            other => DbVal::Text(other.to_string()),
        };
        vals.push(v);
    }
    (cols, vals)
}

fn fallback_value(row: &AnyRow, i: usize) -> Value {
    if let Ok(s) = row.try_get::<String, _>(i) {
        return Value::String(s);
    }
    if let Ok(n) = row.try_get::<i64, _>(i) {
        return Value::from(n);
    }
    if let Ok(f) = row.try_get::<f64, _>(i) {
        return f64_to_value(f);
    }
    if let Ok(b) = row.try_get::<bool, _>(i) {
        return Value::from(if b { 1 } else { 0 });
    }
    if let Ok(b) = row.try_get::<Vec<u8>, _>(i) {
        return Value::String(String::from_utf8_lossy(&b).to_string());
    }
    Value::Null
}

// ---------------------------------------------------------------- 查询/执行

/// 预处理 SQL 与绑定参数：`DbVal::Null` 直接内联为 SQL `NULL` 字面量，
/// 避免 sqlx `Any` 把 NULL 按 TEXT 类型绑定导致 PostgreSQL 等强类型库报类型不匹配；
/// 其余参数保留占位符并交给 `dialect_sql_for` 做方言改写。
fn prepare_sql_binds<'a>(sql: &str, binds: &'a [DbVal]) -> (String, Vec<&'a DbVal>) {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut kept: Vec<&DbVal> = Vec::new();
    let mut i = 0usize;
    let mut idx = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.extend(&chars[start..i]);
            continue;
        }
        if c == '?' {
            match binds.get(idx) {
                Some(DbVal::Null) => out.push_str("NULL"),
                Some(b) => {
                    out.push('?');
                    kept.push(b);
                }
                None => out.push('?'),
            }
            idx += 1;
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    (dialect_sql_for(dialect(), &out), kept)
}

async fn fetch_all_inner(pool: &AnyPool, sql: &str, binds: &[DbVal]) -> AppResult<Vec<AnyRow>> {
    let (sql, vals) = prepare_sql_binds(sql, binds);
    let mut q = sqlx::query(&sql);
    for b in vals {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(v),
            DbVal::Real(v) => q.bind(v),
            DbVal::Text(s) => q.bind(s.as_str()),
        };
    }
    let rows = q.fetch_all(pool).await?;
    Ok(rows)
}

/// 查询多行 → Vec<Map>
pub async fn fetch_all(pool: &AnyPool, sql: &str, binds: &[DbVal]) -> AppResult<Vec<RowMap>> {
    let rows = fetch_all_inner(pool, sql, binds).await?;
    Ok(rows.iter().map(row_to_map).collect())
}

/// 查询单行 → Option<Map>
pub async fn fetch_one(pool: &AnyPool, sql: &str, binds: &[DbVal]) -> AppResult<Option<RowMap>> {
    let rows = fetch_all_inner(pool, sql, binds).await?;
    Ok(rows.first().map(row_to_map))
}

async fn fetch_scalar_raw(pool: &AnyPool, sql: &str, binds: &[DbVal]) -> AppResult<Option<Value>> {
    let rows = fetch_all_inner(pool, sql, binds).await?;
    Ok(rows.first().and_then(|row| {
        let cols = row.columns();
        let first = cols.first()?;
        let map = row_to_map(row);
        map.get(first.name()).cloned()
    }))
}

pub async fn fetch_scalar_str(
    pool: &AnyPool,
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
    pool: &AnyPool,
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
    pool: &AnyPool,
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

pub async fn count(pool: &AnyPool, sql: &str, binds: &[DbVal]) -> AppResult<i64> {
    Ok(fetch_scalar_i64(pool, sql, binds).await?.unwrap_or(0))
}

pub async fn exists(pool: &AnyPool, sql: &str, binds: &[DbVal]) -> AppResult<bool> {
    Ok(fetch_scalar_raw(pool, sql, binds).await?.is_some())
}

/// 执行写语句，返回影响行数
pub async fn execute(pool: &AnyPool, sql: &str, binds: &[DbVal]) -> AppResult<u64> {
    let (sql, vals) = prepare_sql_binds(sql, binds);
    let mut q = sqlx::query(&sql);
    for b in vals {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(v),
            DbVal::Real(v) => q.bind(v),
            DbVal::Text(s) => q.bind(s.as_str()),
        };
    }
    let res = q.execute(pool).await?;
    Ok(res.rows_affected())
}

/// 执行 INSERT 并返回自增主键（SQLite `last_insert_rowid` / MySQL `last_insert_id` /
/// PostgreSQL `RETURNING id`）。
pub async fn insert(pool: &AnyPool, sql: &str, binds: &[DbVal]) -> AppResult<i64> {
    let (sql, vals) = prepare_sql_binds(sql, binds);
    if dialect() == Dialect::Postgres {
        let trimmed = sql.trim().trim_end_matches(';');
        if !trimmed.to_ascii_uppercase().contains("RETURNING") {
            let qsql = format!("{trimmed} RETURNING id");
            let mut q = sqlx::query(&qsql);
            for b in vals {
                q = match b {
                    DbVal::Null => q.bind(Option::<String>::None),
                    DbVal::Int(v) => q.bind(*v),
                    DbVal::Real(v) => q.bind(*v),
                    DbVal::Text(s) => q.bind(s.as_str()),
                };
            }
            let row = q.fetch_one(pool).await?;
            return Ok(row.try_get::<i64, _>(0).unwrap_or(0));
        }
    }
    let mut q = sqlx::query(&sql);
    for b in vals {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(v),
            DbVal::Real(v) => q.bind(v),
            DbVal::Text(s) => q.bind(s.as_str()),
        };
    }
    let res = q.execute(pool).await?;
    Ok(res.last_insert_id().unwrap_or(0))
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

/// 构造按当前方言的 upsert 语句（`?` 占位符，执行前由 `dialect_sql` 处理占位符）。
///
/// - SQLite / PostgreSQL：`INSERT ... ON CONFLICT (keys) DO UPDATE SET c = excluded.c`
/// - MySQL：`INSERT ... ON DUPLICATE KEY UPDATE c = VALUES(c)`
pub fn upsert_sql_for(d: Dialect, table: &str, cols: &[&str], conflict_keys: &[&str]) -> String {
    let q = |s: &str| quote_ident_for(d, s);
    let col_list = cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
    let placeholders = vec!["?"; cols.len()].join(", ");
    let set_cols: Vec<&str> = cols
        .iter()
        .filter(|c| !conflict_keys.contains(c))
        .copied()
        .collect();
    match d {
        Dialect::MySql => {
            let update_clause = if set_cols.is_empty() {
                // 没有非键列时保持原行（等价 DO NOTHING）
                let k = conflict_keys.first().copied().unwrap_or(cols[0]);
                format!("{0} = {0}", q(k))
            } else {
                set_cols
                    .iter()
                    .map(|c| format!("{0} = VALUES({0})", q(c)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            format!(
                "INSERT INTO {} ({col_list}) VALUES ({placeholders}) ON DUPLICATE KEY UPDATE {update_clause}",
                q(table)
            )
        }
        _ => {
            let keys = conflict_keys
                .iter()
                .map(|k| q(k))
                .collect::<Vec<_>>()
                .join(", ");
            if set_cols.is_empty() {
                // 对齐 Python `_cached_stmt`：SQLite/PG 仅在存在非键列时才生成
                // ON CONFLICT DO UPDATE，否则保持普通 INSERT（让唯一冲突照常报错）。
                let _ = keys;
                format!(
                    "INSERT INTO {} ({col_list}) VALUES ({placeholders})",
                    q(table)
                )
            } else {
                let set_list = set_cols
                    .iter()
                    .map(|c| format!("{0} = excluded.{0}", q(c)))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "INSERT INTO {} ({col_list}) VALUES ({placeholders}) ON CONFLICT({keys}) DO UPDATE SET {set_list}",
                    q(table)
                )
            }
        }
    }
}

fn upsert_sql(table: &str, cols: &[&str], conflict_keys: &[&str]) -> String {
    upsert_sql_for(dialect(), table, cols, conflict_keys)
}

#[derive(Debug, Clone)]
struct TableMeta {
    columns: Vec<String>,
    pk: Vec<String>,
    unique: Option<Vec<String>>,
}

type TableMetaCache = HashMap<(Dialect, String), Arc<TableMeta>>;
static TABLE_META_CACHE: OnceLock<Mutex<TableMetaCache>> = OnceLock::new();

fn table_meta_cache() -> &'static Mutex<TableMetaCache> {
    TABLE_META_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 查询表列/主键/首个唯一约束（缓存）。用于对齐 Python `_filter_cols` + `_default_conflict_keys`。
async fn load_table_meta(pool: &AnyPool, table: &str) -> AppResult<Arc<TableMeta>> {
    validate_ident(table)?;
    let d = dialect();
    if let Some(m) = table_meta_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(d, table.to_string()))
        .cloned()
    {
        return Ok(m);
    }
    let mut columns: Vec<String> = Vec::new();
    let mut pk: Vec<String> = Vec::new();
    let mut unique: Option<Vec<String>> = None;
    match d {
        Dialect::Sqlite => {
            let rows = fetch_all(
                pool,
                "SELECT name, pk FROM pragma_table_info(?) ORDER BY cid",
                &[DbVal::text(table)],
            )
            .await?;
            for r in rows {
                let Some(name) = r.get("name").and_then(Value::as_str) else {
                    continue;
                };
                columns.push(name.to_string());
                let is_pk = r
                    .get("pk")
                    .map(|v| v.as_i64().unwrap_or(0) != 0)
                    .unwrap_or(false);
                if is_pk {
                    pk.push(name.to_string());
                }
            }
            if pk.is_empty() {
                if let Ok(idxs) = fetch_all(
                    pool,
                    "SELECT name FROM pragma_index_list(?) WHERE \"unique\" = 1 ORDER BY seq",
                    &[DbVal::text(table)],
                )
                .await
                {
                    for idx in idxs {
                        let Some(ix_name) = idx.get("name").and_then(Value::as_str) else {
                            continue;
                        };
                        if let Ok(cols) = fetch_all(
                            pool,
                            "SELECT name FROM pragma_index_info(?) ORDER BY seqno",
                            &[DbVal::text(ix_name)],
                        )
                        .await
                        {
                            let cols_vec: Vec<String> = cols
                                .iter()
                                .filter_map(|r| {
                                    r.get("name").and_then(Value::as_str).map(str::to_string)
                                })
                                .collect();
                            if !cols_vec.is_empty() {
                                unique = Some(cols_vec);
                                break;
                            }
                        }
                    }
                }
            }
        }
        Dialect::MySql => {
            let rows = fetch_all(
                pool,
                "SELECT COLUMN_NAME AS name, COLUMN_KEY AS ckey FROM information_schema.COLUMNS \
                 WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION",
                &[DbVal::text(table)],
            )
            .await?;
            for r in rows {
                let Some(name) = r.get("name").and_then(Value::as_str) else {
                    continue;
                };
                columns.push(name.to_string());
                if r.get("ckey").and_then(Value::as_str) == Some("PRI") {
                    pk.push(name.to_string());
                }
            }
            if pk.is_empty() {
                if let Ok(rows) = fetch_all(
                    pool,
                    "SELECT INDEX_NAME AS idx, COLUMN_NAME AS col FROM information_schema.STATISTICS \
                     WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? AND NON_UNIQUE = 0 \
                       AND INDEX_NAME <> 'PRIMARY' ORDER BY INDEX_NAME, SEQ_IN_INDEX",
                    &[DbVal::text(table)],
                )
                .await
                {
                    let mut cur_idx = String::new();
                    let mut cur_cols: Vec<String> = Vec::new();
                    for r in rows {
                        let idx = r.get("idx").and_then(Value::as_str).unwrap_or("");
                        let col = r.get("col").and_then(Value::as_str).unwrap_or("");
                        if col.is_empty() {
                            continue;
                        }
                        if !cur_idx.is_empty() && idx != cur_idx {
                            break;
                        }
                        cur_idx = idx.to_string();
                        cur_cols.push(col.to_string());
                    }
                    if !cur_cols.is_empty() {
                        unique = Some(cur_cols);
                    }
                }
            }
        }
        Dialect::Postgres => {
            let rows = fetch_all(
                pool,
                "SELECT a.attname AS name, EXISTS (SELECT 1 FROM pg_index i \
                   WHERE i.indrelid = a.attrelid AND i.indisprimary AND a.attnum = ANY(i.indkey)) AS pk \
                 FROM pg_attribute a WHERE a.attrelid = to_regclass(?) AND a.attnum > 0 \
                   AND NOT a.attisdropped ORDER BY a.attnum",
                &[DbVal::text(table)],
            )
            .await?;
            for r in rows {
                let Some(name) = r.get("name").and_then(Value::as_str) else {
                    continue;
                };
                columns.push(name.to_string());
                let is_pk = match r.get("pk") {
                    Some(Value::Bool(b)) => *b,
                    Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
                    Some(Value::String(s)) => matches!(s.as_str(), "t" | "true" | "1"),
                    _ => false,
                };
                if is_pk {
                    pk.push(name.to_string());
                }
            }
            if pk.is_empty() {
                if let Ok(rows) = fetch_all(
                    pool,
                    "SELECT ic.relname AS idx, a.attname AS col FROM pg_index i \
                     JOIN pg_class ic ON ic.oid = i.indexrelid \
                     JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
                     WHERE i.indrelid = to_regclass(?) AND i.indisunique AND NOT i.indisprimary \
                     ORDER BY ic.relname, array_position(i.indkey, a.attnum)",
                    &[DbVal::text(table)],
                )
                .await
                {
                    let mut cur_idx = String::new();
                    let mut cur_cols: Vec<String> = Vec::new();
                    for r in rows {
                        let idx = r.get("idx").and_then(Value::as_str).unwrap_or("");
                        let col = r.get("col").and_then(Value::as_str).unwrap_or("");
                        if col.is_empty() {
                            continue;
                        }
                        if !cur_idx.is_empty() && idx != cur_idx {
                            break;
                        }
                        cur_idx = idx.to_string();
                        cur_cols.push(col.to_string());
                    }
                    if !cur_cols.is_empty() {
                        unique = Some(cur_cols);
                    }
                }
            }
        }
    }
    if columns.is_empty() {
        return Err(AppError::Other(format!(
            "表 {table} 不存在或无法读取列信息"
        )));
    }
    let meta = Arc::new(TableMeta {
        columns,
        pk,
        unique,
    });
    table_meta_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((d, table.to_string()), meta.clone());
    Ok(meta)
}

/// 对齐 Python `_filter_cols` + `_default_conflict_keys`：裁剪未知列并推导冲突键。
fn prepare_upsert_parts(
    meta: &TableMeta,
    table: &str,
    row: &RowMap,
    conflict_keys: &[&str],
) -> AppResult<Option<(RowMap, Vec<String>)>> {
    let known: HashSet<&str> = meta.columns.iter().map(String::as_str).collect();
    let filtered: RowMap = row
        .iter()
        .filter(|(k, _)| known.contains(k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if filtered.is_empty() {
        return Ok(None);
    }
    let keys: Vec<String> = if !conflict_keys.is_empty() {
        conflict_keys.iter().map(|k| k.to_string()).collect()
    } else if !meta.pk.is_empty() {
        meta.pk.clone()
    } else if let Some(u) = &meta.unique {
        u.clone()
    } else {
        return Err(AppError::Other(format!(
            "表 {table} 没有主键或唯一约束，无法 upsert"
        )));
    };
    for k in &keys {
        validate_ident(k)?;
    }
    Ok(Some((filtered, keys)))
}

/// 通用单行 upsert（与 Python `db.upsert(conn, table, values)` 等价）
pub async fn upsert_row(
    pool: &AnyPool,
    table: &str,
    row: &RowMap,
    conflict_keys: &[&str],
) -> AppResult<()> {
    if row.is_empty() {
        return Ok(());
    }
    let meta = load_table_meta(pool, table).await?;
    let Some((filtered, keys)) = prepare_upsert_parts(&meta, table, row, conflict_keys)? else {
        return Ok(());
    };
    let keys_ref: Vec<&str> = keys.iter().map(String::as_str).collect();
    let cols: Vec<&str> = filtered.keys().map(String::as_str).collect();
    let sql = upsert_sql(table, &cols, &keys_ref);
    execute(pool, &sql, &row_binds(&filtered)).await?;
    Ok(())
}

/// 批量 upsert（单事务；按列集合分组、同组复用语句；任一行失败整体回滚）
pub async fn upsert_many(
    pool: &AnyPool,
    table: &str,
    rows: &[RowMap],
    conflict_keys: &[&str],
) -> AppResult<usize> {
    if rows.is_empty() {
        return Ok(0);
    }
    let meta = load_table_meta(pool, table).await?;
    let mut groups: HashMap<Vec<String>, Vec<RowMap>> = HashMap::new();
    let mut order: Vec<Vec<String>> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for row in rows {
        if let Some((filtered, row_keys)) = prepare_upsert_parts(&meta, table, row, conflict_keys)?
        {
            if keys.is_empty() {
                keys = row_keys;
            }
            let cols: Vec<String> = filtered.keys().cloned().collect();
            if !groups.contains_key(&cols) {
                order.push(cols.clone());
            }
            groups.entry(cols).or_default().push(filtered);
        }
    }
    if groups.is_empty() {
        return Ok(rows.len());
    }
    let mut tx = pool.begin().await?;
    for cols in order {
        let group = &groups[&cols];
        let keys_ref: Vec<&str> = keys.iter().map(String::as_str).collect();
        let cols_ref: Vec<&str> = cols.iter().map(String::as_str).collect();
        let base_sql = upsert_sql(table, &cols_ref, &keys_ref);
        for row in group {
            let binds = row_binds(row);
            let (sql, vals) = prepare_sql_binds(&base_sql, &binds);
            let mut q = sqlx::query(&sql);
            for b in vals {
                q = match b {
                    DbVal::Null => q.bind(Option::<String>::None),
                    DbVal::Int(v) => q.bind(v),
                    DbVal::Real(v) => q.bind(v),
                    DbVal::Text(s) => q.bind(s.as_str()),
                };
            }
            q.execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(rows.len())
}

async fn upsert_row_tx(
    tx: &mut sqlx::Transaction<'_, Any>,
    table: &str,
    row: &RowMap,
    keys: &[String],
) -> AppResult<()> {
    validate_ident(table)?;
    if row.is_empty() {
        return Ok(());
    }
    let keys_ref: Vec<&str> = keys.iter().map(String::as_str).collect();
    let cols: Vec<&str> = row.keys().map(String::as_str).collect();
    for c in &cols {
        validate_ident(c)?;
    }
    let binds = row_binds(row);
    let (sql, vals) = prepare_sql_binds(&upsert_sql(table, &cols, &keys_ref), &binds);
    let mut q = sqlx::query(&sql);
    for b in vals {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(v),
            DbVal::Real(v) => q.bind(v),
            DbVal::Text(s) => q.bind(s.as_str()),
        };
    }
    q.execute(&mut **tx).await?;
    Ok(())
}

/// 单事务「按条件删除旧行 + 批量写入新行」（迁移逐票原子替换，失败整体回滚）。
pub async fn replace_rows(
    pool: &AnyPool,
    delete_sql: &str,
    delete_binds: &[DbVal],
    table: &str,
    rows: &[RowMap],
    conflict_keys: &[&str],
) -> AppResult<usize> {
    let meta = load_table_meta(pool, table).await?;
    let mut prepared: Vec<(RowMap, Vec<String>)> = Vec::new();
    for row in rows {
        if let Some(p) = prepare_upsert_parts(&meta, table, row, conflict_keys)? {
            prepared.push(p);
        }
    }
    let mut tx = pool.begin().await?;
    let (sql, vals) = prepare_sql_binds(delete_sql, delete_binds);
    let mut q = sqlx::query(&sql);
    for b in vals {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(v),
            DbVal::Real(v) => q.bind(v),
            DbVal::Text(s) => q.bind(s.as_str()),
        };
    }
    q.execute(&mut *tx).await?;
    for (row, keys) in &prepared {
        upsert_row_tx(&mut tx, table, row, keys).await?;
    }
    tx.commit().await?;
    Ok(rows.len())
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
async fn get_meta_sql() -> &'static str {
    match dialect() {
        // MySQL 中 key/value 为关键字，需要反引号
        Dialect::MySql => "SELECT `value` FROM `meta` WHERE `key` = ?",
        _ => "SELECT value FROM meta WHERE key = ?",
    }
}

pub async fn get_meta(pool: &AnyPool, key: &str) -> AppResult<Option<String>> {
    fetch_scalar_str(pool, get_meta_sql().await, &[t(key)]).await
}

pub async fn set_meta(pool: &AnyPool, key: &str, value: &str) -> AppResult<()> {
    let sql = match dialect() {
        Dialect::MySql => {
            "INSERT INTO `meta` (`key`, `value`) VALUES (?, ?) ON DUPLICATE KEY UPDATE `value` = VALUES(`value`)"
        }
        _ => {
            "INSERT INTO meta (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value"
        }
    };
    execute(pool, sql, &[t(key), t(value)]).await?;
    Ok(())
}

pub async fn del_meta(pool: &AnyPool, key: &str) -> AppResult<()> {
    let sql = match dialect() {
        Dialect::MySql => "DELETE FROM `meta` WHERE `key` = ?",
        _ => "DELETE FROM meta WHERE key = ?",
    };
    execute(pool, sql, &[t(key)]).await?;
    Ok(())
}

/// 与原 store.set_fetch_meta 一致：key = `fetch:{kind}:{date}`，值为当前 ISO 时间
pub async fn set_fetch_meta(pool: &AnyPool, date_: &str, kind: &str) -> AppResult<()> {
    let key = format!("fetch:{kind}:{date_}");
    set_meta(pool, &key, &time::now_iso_secs()).await
}

pub async fn get_fetch_meta(pool: &AnyPool, date_: &str, kind: &str) -> AppResult<Option<String>> {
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

pub fn sqlite_path_from_url(url: &str, cfg: &Config) -> Result<std::path::PathBuf, AppError> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("sqlite:") {
        return Err(AppError::Other(format!(
            "不是 SQLite 连接串（STOCK_DATABASE_URL={url}）"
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

fn sqlite_schema() -> &'static str {
    include_str!("../migrations/001_schema.sql")
}
fn mysql_schema() -> &'static str {
    include_str!("../migrations/001_schema_mysql.sql")
}
fn postgres_schema() -> &'static str {
    include_str!("../migrations/001_schema_postgres.sql")
}

/// 去掉 schema 文件开头的说明注释（逻辑备份的 `schema.sql` 直接由语句组成）。
fn strip_leading_sql_comments(mut s: &str) -> &str {
    loop {
        let t = s.trim_start();
        if let Some(rest) = t.strip_prefix("--") {
            s = rest.split_once('\n').map(|(_, r)| r).unwrap_or("");
        } else {
            return t;
        }
    }
}

/// 指定方言的完整 DDL（表 + 索引，已去掉文件头注释）。
pub fn schema_ddl(d: Dialect) -> &'static str {
    match d {
        Dialect::Sqlite => strip_leading_sql_comments(sqlite_schema()),
        Dialect::MySql => strip_leading_sql_comments(mysql_schema()),
        Dialect::Postgres => strip_leading_sql_comments(postgres_schema()),
    }
}

/// 把 DDL 脚本拆成单条语句（跳过 `--` 注释，正确处理单引号字符串）。
pub fn split_sql_statements(script: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = script.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            // 行注释
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '\'' {
            cur.push(c);
            i += 1;
            while i < chars.len() {
                cur.push(chars[i]);
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        cur.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == ';' {
            let stmt = cur.trim().to_string();
            if !stmt.is_empty() {
                out.push(stmt);
            }
            cur.clear();
            i += 1;
            continue;
        }
        cur.push(c);
        i += 1;
    }
    let stmt = cur.trim().to_string();
    if !stmt.is_empty() {
        out.push(stmt);
    }
    out
}

fn is_index_stmt(stmt: &str) -> bool {
    let u = stmt.trim_start().to_ascii_uppercase();
    u.starts_with("CREATE INDEX") || u.starts_with("CREATE UNIQUE INDEX")
}

/// 只执行基线 DDL 里的建表语句（MySQL 的索引内联在 CREATE TABLE 中）。
async fn apply_table_schema(pool: &AnyPool, ddl: &str) -> AppResult<()> {
    for stmt in split_sql_statements(ddl) {
        if is_index_stmt(&stmt) {
            continue;
        }
        sqlx::query(&stmt).execute(pool).await?;
    }
    Ok(())
}

/// 执行基线 DDL 里的显式索引（SQLite / PostgreSQL）。
async fn apply_index_schema(pool: &AnyPool, ddl: &str) -> AppResult<()> {
    for stmt in split_sql_statements(ddl) {
        if !is_index_stmt(&stmt) {
            continue;
        }
        sqlx::query(&stmt).execute(pool).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------- 自动增量迁移
//
// 对齐源 `app/data/db.py::migrate()/ensure_indexes()`，并补充版本记录：
//   1. 基线 DDL 幂等建表（新库一次建齐；存量库跳过已有表）；
//   2. `migrate_legacy`：给存量表补新增列、删废弃索引/表/列（只增不删数据）；
//   3. `ensure_indexes`：按方言检查并补建查询热点索引；
//   4. 将当前迁移版本写入 `meta.schema_version`，后续新增结构变更按版本追加。
// 所有步骤都幂等，可在每次启动时重复执行，无需停机手工改库。
pub const SCHEMA_VERSION: i64 = 3;

const MIGRATE_ADD: &[(&str, &[(&str, &str)])] = &[
    ("diary", &[("profit_pct", "REAL")]),
    ("hot_rank_snapshot", &[("price", "REAL")]),
    (
        "call_auction_snapshot",
        &[("float_mv", "REAL"), ("free_float_mv", "REAL")],
    ),
    (
        "game_session",
        &[
            ("mode", "VARCHAR(64) DEFAULT 'daily'"),
            ("style", "VARCHAR(64) DEFAULT 'verdict'"),
            ("blind", "INTEGER DEFAULT 1"),
            ("warm_start", "INTEGER DEFAULT 20"),
        ],
    ),
    ("game_step", &[("predict", "TEXT"), ("hit", "INTEGER")]),
    (
        "watchlist",
        &[
            ("alert_price_down", "REAL"),
            ("alert_ma", "INTEGER"),
            ("alert_ma_dir", "VARCHAR(16) DEFAULT 'both'"),
            ("add_price", "REAL"),
        ],
    ),
    (
        "strategy_pick_perf",
        &[
            ("meta_json", "TEXT"),
            ("n_oo", "REAL"),
            ("n_oc", "REAL"),
            ("n_co", "REAL"),
            ("n_cc", "REAL"),
            ("untradable", "INTEGER"),
            ("pending_reason", "VARCHAR(32)"),
        ],
    ),
    ("limit_up_pool", &[("up_reason", "TEXT")]),
    (
        "nt_shareholders",
        &[("report_type", "VARCHAR(32) DEFAULT 'TOP10'")],
    ),
    (
        "nt_positions_analysis",
        &[
            ("est_cost_opt", "REAL"),
            ("est_cost_con", "REAL"),
            ("profit_rate_opt", "REAL"),
            ("profit_rate_con", "REAL"),
            ("confidence", "VARCHAR(8)"),
        ],
    ),
    (
        "nt_corporate_actions",
        &[
            ("ts_code", "TEXT"),
            ("ex_date", "TEXT"),
            ("bonus_ratio", "REAL"),
            ("transfer_ratio", "REAL"),
            ("cash_dividend", "REAL"),
            ("rights_ratio", "REAL"),
            ("rights_price", "REAL"),
            ("ann_date", "TEXT"),
        ],
    ),
    ("portfolio_position", &[("frac_shares", "REAL DEFAULT 0")]),
    ("nt_history_cost", &[("basis_date", "VARCHAR(16)")]),
    (
        "track_pool",
        &[
            ("latest_raw", "REAL"),
            ("entry_raw", "REAL"),
            ("entry_stop_raw", "REAL"),
        ],
    ),
];

const MIGRATE_DROP_INDEX: &[(&str, &str)] = &[
    ("sector_fund_flow", "idx_sector_fiz_code_date"),
    ("track_pool", "idx_track_pool_archived_status"),
];
const MIGRATE_DROP_TABLE: &[&str] = &["signals"];
const MIGRATE_DROP_COLUMN: &[(&str, &str)] = &[("track_pool", "archived")];

/// 需要保证存在的查询热点索引：(表, 索引名, 列, 是否唯一)。
const ENSURE_INDEXES: &[(&str, &str, &[&str], bool)] = &[
    ("daily_kline", "idx_daily_kline_date", &["date"], false),
    (
        "daily_kline",
        "idx_daily_kline_date_amount",
        &["date", "amount"],
        false,
    ),
    (
        "sector_fund_flow",
        "idx_sector_biz_code_date",
        &["biz", "code", "date"],
        false,
    ),
    (
        "sector_fund_flow_cls",
        "idx_sector_biz_code_date_cls",
        &["biz", "code", "date"],
        false,
    ),
    (
        "strategy_pick_perf",
        "idx_pick_perf_signal_date",
        &["signal_date"],
        false,
    ),
    (
        "strategy_pick_perf",
        "idx_pick_perf_code_date",
        &["code", "signal_date"],
        false,
    ),
    (
        "strategy_pick_perf",
        "idx_pick_perf_list",
        &["signal_date", "strategy", "score"],
        false,
    ),
    (
        "hot_rank_snapshot",
        "idx_hot_rank_code_ts",
        &["code", "source", "snap_ts"],
        false,
    ),
    (
        "portfolio_trade",
        "idx_portfolio_trade_pid",
        &["portfolio_id", "id"],
        false,
    ),
    (
        "watchlist",
        "idx_watchlist_sort",
        &["sort_order", "id"],
        false,
    ),
    (
        "game_trade",
        "idx_game_trade_session",
        &["session_id"],
        false,
    ),
    ("track_pool", "idx_track_pool_status", &["status"], false),
    (
        "nt_shareholders",
        "idx_nt_holder_unique",
        &["ts_code", "holder_name", "end_date", "report_type"],
        true,
    ),
    ("nt_shareholders", "idx_nt_holder_code", &["ts_code"], false),
    ("nt_shareholders", "idx_nt_holder_end", &["end_date"], false),
    (
        "nt_shareholders",
        "idx_nt_holder_rpt",
        &["report_type"],
        false,
    ),
    (
        "nt_market_data",
        "idx_nt_mkt_code_date",
        &["ts_code", "trade_date"],
        false,
    ),
    (
        "nt_positions_analysis",
        "idx_nt_pos_holder",
        &["holder_name"],
        false,
    ),
    (
        "nt_positions_analysis",
        "idx_nt_pos_conf",
        &["confidence"],
        false,
    ),
    (
        "nt_positions_analysis",
        "idx_nt_pos_latest",
        &["is_latest"],
        false,
    ),
    (
        "nt_positions_analysis",
        "idx_nt_pos_code",
        &["ts_code"],
        false,
    ),
    ("nt_corporate_actions", "idx_ca_code", &["ts_code"], false),
    ("nt_history_cost", "idx_nt_hist_code", &["ts_code"], false),
    (
        "bank_rsi_daily",
        "idx_rsi_code_date",
        &["ts_code", "trade_date"],
        false,
    ),
    (
        "watchlist_group_item",
        "idx_watchlist_group_item_watchlist",
        &["watchlist_id"],
        false,
    ),
    (
        "watchlist_group_item",
        "idx_watchlist_group_item_group",
        &["group_id"],
        false,
    ),
    ("auth_session", "idx_auth_session_user", &["user_id"], false),
    (
        "call_auction_snapshot",
        "idx_call_auction_code_date",
        &["code", "date"],
        false,
    ),
    (
        "cb_volume_pool",
        "idx_cb_volume_code_date",
        &["code", "date"],
        false,
    ),
    (
        "cls_industry_board_snapshot",
        "idx_cls_industry_snap_ts",
        &["snap_ts"],
        false,
    ),
];

async fn table_exists(pool: &AnyPool, table: &str) -> AppResult<bool> {
    let rows = match dialect() {
        Dialect::Sqlite => {
            fetch_all(
                pool,
                "SELECT name FROM sqlite_master WHERE type='table' AND name = ?",
                &[t(table)],
            )
            .await?
        }
        Dialect::MySql => {
            fetch_all(
                pool,
                "SELECT table_name AS name FROM information_schema.tables \
                 WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE' AND table_name = ?",
                &[t(table)],
            )
            .await?
        }
        Dialect::Postgres => {
            fetch_all(
                pool,
                "SELECT table_name::text AS name FROM information_schema.tables \
                 WHERE table_schema = current_schema() AND table_name = ?",
                &[t(table)],
            )
            .await?
        }
    };
    Ok(!rows.is_empty())
}

async fn column_exists(pool: &AnyPool, table: &str, column: &str) -> AppResult<bool> {
    let rows = match dialect() {
        Dialect::Sqlite => {
            let sql = format!(
                "PRAGMA table_info({})",
                quote_ident_for(Dialect::Sqlite, table)
            );
            fetch_all(pool, &sql, &[]).await?
        }
        Dialect::MySql => {
            fetch_all(
                pool,
                "SELECT column_name AS name FROM information_schema.columns \
                 WHERE table_schema = DATABASE() AND table_name = ? AND column_name = ?",
                &[t(table), t(column)],
            )
            .await?
        }
        Dialect::Postgres => {
            fetch_all(
                pool,
                "SELECT column_name::text AS name FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = ? AND column_name = ?",
                &[t(table), t(column)],
            )
            .await?
        }
    };
    if rows.is_empty() {
        return Ok(false);
    }
    match dialect() {
        Dialect::Sqlite => Ok(rows
            .iter()
            .any(|r| r.get("name").and_then(Value::as_str) == Some(column))),
        _ => Ok(true),
    }
}

async fn index_exists(pool: &AnyPool, table: &str, index: &str) -> AppResult<bool> {
    let rows =
        match dialect() {
            Dialect::Sqlite => fetch_all(
                pool,
                "SELECT name FROM sqlite_master WHERE type='index' AND tbl_name = ? AND name = ?",
                &[t(table), t(index)],
            )
            .await?,
            Dialect::MySql => {
                fetch_all(
                    pool,
                    "SELECT index_name AS name FROM information_schema.statistics \
                 WHERE table_schema = DATABASE() AND table_name = ? AND index_name = ?",
                    &[t(table), t(index)],
                )
                .await?
            }
            Dialect::Postgres => {
                fetch_all(
                    pool,
                    "SELECT indexname::text AS name FROM pg_indexes \
                 WHERE schemaname = current_schema() AND tablename = ? AND indexname = ?",
                    &[t(table), t(index)],
                )
                .await?
            }
        };
    Ok(!rows.is_empty())
}

fn ddl_for_dialect(d: Dialect, ddl: &str) -> String {
    if d == Dialect::Postgres {
        ddl.replace("REAL", "DOUBLE PRECISION")
    } else {
        ddl.to_string()
    }
}

/// 对齐源 `db.migrate()`：仅补列/删废弃对象，不破坏存量数据。
pub async fn migrate_legacy(pool: &AnyPool) -> AppResult<()> {
    if !table_exists(pool, "diary").await? {
        return Ok(());
    }
    let d = dialect();
    for (table, cols) in MIGRATE_ADD {
        if !table_exists(pool, table).await? {
            continue;
        }
        for (name, ddl) in *cols {
            if !column_exists(pool, table, name).await? {
                let sql = format!(
                    "ALTER TABLE {} ADD COLUMN {} {}",
                    quote_ident_for(d, table),
                    quote_ident_for(d, name),
                    ddl_for_dialect(d, ddl)
                );
                execute(pool, &sql, &[]).await?;
            }
        }
    }
    for (table, idx) in MIGRATE_DROP_INDEX {
        if !table_exists(pool, table).await? || !index_exists(pool, table, idx).await? {
            continue;
        }
        let sql = if d == Dialect::MySql {
            format!(
                "DROP INDEX {} ON {}",
                quote_ident_for(d, idx),
                quote_ident_for(d, table)
            )
        } else {
            format!("DROP INDEX {}", quote_ident_for(d, idx))
        };
        // 删不掉只是多占空间，不阻断启动（对齐源 warning）。
        if let Err(e) = execute(pool, &sql, &[]).await {
            eprintln!("[migrate] drop index {idx} skipped: {}", e.message());
        }
    }
    for table in MIGRATE_DROP_TABLE {
        if !table_exists(pool, table).await? {
            continue;
        }
        let sql = format!("DROP TABLE {}", quote_ident_for(d, table));
        if let Err(e) = execute(pool, &sql, &[]).await {
            eprintln!("[migrate] drop table {table} skipped: {}", e.message());
        }
    }
    for (table, col) in MIGRATE_DROP_COLUMN {
        if !table_exists(pool, table).await? || !column_exists(pool, table, col).await? {
            continue;
        }
        let sql = format!(
            "ALTER TABLE {} DROP COLUMN {}",
            quote_ident_for(d, table),
            quote_ident_for(d, col)
        );
        if let Err(e) = execute(pool, &sql, &[]).await {
            eprintln!(
                "[migrate] drop column {table}.{col} skipped: {}",
                e.message()
            );
        }
    }
    Ok(())
}

/// 对齐源 `db.ensure_indexes()`：缺索引则补建；列尚不存在时跳过，其它错误向上抛。
pub async fn ensure_indexes(pool: &AnyPool) -> AppResult<()> {
    let d = dialect();
    let mut created = 0usize;
    for (table, idx, cols, unique) in ENSURE_INDEXES {
        if !table_exists(pool, table).await? || index_exists(pool, table, idx).await? {
            continue;
        }
        let col_sql = cols
            .iter()
            .map(|c| quote_ident_for(d, c))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "CREATE {}INDEX {} ON {} ({col_sql})",
            if *unique { "UNIQUE " } else { "" },
            quote_ident_for(d, idx),
            quote_ident_for(d, table)
        );
        if let Err(e) = execute(pool, &sql, &[]).await {
            let msg = e.message().to_ascii_lowercase();
            if msg.contains("no such column")
                || msg.contains("unknown column")
                || msg.contains("does not exist")
            {
                eprintln!("[migrate] index {idx} skipped: {}", e.message());
                continue;
            }
            return Err(e);
        }
        created += 1;
    }
    if d == Dialect::Sqlite {
        if created > 0 {
            // 仅新建索引时重算统计信息；存量库每次启动全量 ANALYZE 在 GB 级库上会拖慢启动。
            let _ = execute(pool, "ANALYZE", &[]).await;
        } else {
            let _ = execute(pool, "PRAGMA optimize", &[]).await;
        }
    }
    Ok(())
}

/// 当前数据库中的用户表名（已过滤系统表，按名称排序；逻辑备份使用）。
pub async fn list_tables(pool: &AnyPool) -> AppResult<Vec<String>> {
    let rows =
        match dialect() {
            Dialect::Sqlite => fetch_all(
                pool,
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                &[],
            )
            .await?,
            Dialect::MySql => {
                fetch_all(
                    pool,
                    "SELECT table_name AS name FROM information_schema.tables \
                 WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE'",
                    &[],
                )
                .await?
            }
            Dialect::Postgres => fetch_all(
                pool,
                "SELECT tablename::text AS name FROM pg_tables WHERE schemaname = current_schema()",
                &[],
            )
            .await?,
        };
    let mut names: Vec<String> = rows
        .into_iter()
        .filter_map(|r| r.get("name").and_then(Value::as_str).map(str::to_string))
        .filter(|n| !n.starts_with("sqlite_") && !n.starts_with("pg_"))
        .collect();
    names.sort();
    Ok(names)
}

/// 当前 `meta.schema_version`（旧库未记录时视为 1）。
pub async fn schema_version(pool: &AnyPool) -> AppResult<i64> {
    let v = get_meta(pool, "schema_version")
        .await?
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(1);
    Ok(v)
}

/// 初始化数据库连接池并按方言建表/建索引。
///
/// 支持：`sqlite:///path/to.db`、`mysql://user:pass@host:3306/db`、
/// `postgres://user:pass@host:5432/db`（`postgresql://` 同义）。
/// 对已打开的连接池执行当前 schema 幂等初始化（供 migrate-db CLI 目标库建表/补列/补索引）。
/// 与 Python `db_migrate._init_target_schema` 一致：只建表/补列/补索引，不向 meta 写 schema_version，
/// 避免跨库行数校验因目标库多出元数据行而误报。
pub async fn ensure_schema(pool: &AnyPool) -> AppResult<()> {
    let ddl = match dialect() {
        Dialect::Sqlite => sqlite_schema(),
        Dialect::MySql => mysql_schema(),
        Dialect::Postgres => postgres_schema(),
    };
    apply_table_schema(pool, ddl).await?;
    migrate_legacy(pool).await?;
    apply_index_schema(pool, ddl).await?;
    ensure_indexes(pool).await?;
    Ok(())
}

pub async fn init_db(cfg: &Config) -> Result<AnyPool, AppError> {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        sqlx::any::install_default_drivers();
    });

    let d = dialect_of_url(&cfg.database_url)?;
    set_dialect(d);

    let small = mem_available_mb() < 2048;
    let max_conns = if small { 8 } else { 15 };

    let connect_url: String = match d {
        Dialect::Sqlite => {
            let path = sqlite_path_from_url(&cfg.database_url, cfg)?;
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            // AnyConnectOptions 不暴露 SqliteConnectOptions 的 pragma 配置：
            // 通过 URL 参数确保文件可创建，PRAGMA 在 after_connect 里设置。
            let base = normalize_url(&cfg.database_url);
            if base.contains('?') {
                if base.contains("mode=") {
                    base
                } else {
                    format!("{base}&mode=rwc")
                }
            } else {
                format!("{base}?mode=rwc")
            }
        }
        Dialect::MySql | Dialect::Postgres => normalize_url(&cfg.database_url),
    };

    let pool: AnyPool = AnyPoolOptions::new()
        .max_connections(max_conns)
        .acquire_timeout(Duration::from_secs(30))
        .max_lifetime(Duration::from_secs(3600))
        .idle_timeout(Duration::from_secs(600))
        .after_connect(move |conn, _meta| {
            Box::pin(async move {
                if d == Dialect::Sqlite {
                    for pragma in [
                        "PRAGMA journal_mode=WAL",
                        "PRAGMA synchronous=NORMAL",
                        "PRAGMA busy_timeout=30000",
                        "PRAGMA cache_size=-64000",
                        "PRAGMA mmap_size=268435456",
                    ] {
                        let _ = sqlx::query(pragma).execute(&mut *conn).await;
                    }
                }
                Ok::<(), sqlx::Error>(())
            })
        })
        .connect(&connect_url)
        .await?;

    let ddl = match d {
        Dialect::Sqlite => sqlite_schema(),
        Dialect::MySql => mysql_schema(),
        Dialect::Postgres => postgres_schema(),
    };
    // 自动无痛迁移顺序（幂等，可反复执行）：
    // 建表 → 存量库补列/清废弃对象 → 显式索引 → 补热点索引 → 记录版本。
    apply_table_schema(&pool, ddl).await?;
    migrate_legacy(&pool).await?;
    apply_index_schema(&pool, ddl).await?;
    ensure_indexes(&pool).await?;
    if schema_version(&pool).await? < SCHEMA_VERSION {
        set_meta(&pool, "schema_version", &SCHEMA_VERSION.to_string()).await?;
    }
    // 对齐 Python store.init_db：新库（无 kline_price_mode 且 daily_kline 为空）直接标记 raw；
    // 存量库（有日线且无标记）留给启动自动迁移判定为 legacy_qfq 后改写。
    if get_meta(&pool, "kline_price_mode").await?.is_none() {
        let has_kline = exists(&pool, "SELECT 1 FROM daily_kline LIMIT 1", &[]).await?;
        if !has_kline {
            set_meta(&pool, "kline_price_mode", "raw").await?;
        }
    }
    crate::store::clear_price_mode_cache();

    Ok(pool)
}

/// 与 Python db.kline_stats 类似的物化缓存由调用方按需处理；
/// 这里提供按年汇总重算（与原 store.refresh_kline_year_stat 等价）。
pub async fn refresh_kline_year_stat(pool: &AnyPool) -> AppResult<(usize, usize)> {
    let cond = crate::codes::non_bj_sql_condition("code");
    let rows = fetch_all(
        pool,
        &format!(
            "SELECT substr(date, 1, 4) AS yr, COUNT(DISTINCT date) AS dates, \
             COUNT(DISTINCT code) AS codes, COUNT(*) AS rows \
             FROM daily_kline WHERE {cond} GROUP BY substr(date, 1, 4)"
        ),
        &[],
    )
    .await?;
    let now = time::now_iso_secs();
    let mut years = BTreeSet::new();
    let mut tx = pool.begin().await?;
    let stat_sql = dialect_sql(&upsert_sql(
        "kline_year_stat",
        &["year", "dates", "codes", "rows", "refreshed_at"],
        &["year"],
    ));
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
        let mut q = sqlx::query(&stat_sql);
        q = q.bind(&yr);
        q = q.bind(dates);
        q = q.bind(codes);
        q = q.bind(cnt);
        q = q.bind(&now);
        q.execute(&mut *tx).await?;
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
            let del_sql = dialect_sql("DELETE FROM kline_year_stat WHERE year = ?");
            sqlx::query(&del_sql).bind(&y).execute(&mut *tx).await?;
        }
    }
    // 按年每票行数
    sqlx::query("DELETE FROM kline_year_code_cnt")
        .execute(&mut *tx)
        .await?;
    let code_rows = fetch_all(
        pool,
        &format!(
            "SELECT substr(date, 1, 4) AS yr, code, COUNT(*) AS cnt FROM daily_kline \
             WHERE {cond} GROUP BY substr(date,1,4), code"
        ),
        &[],
    )
    .await?;
    let cnt_sql = dialect_sql(&upsert_sql(
        "kline_year_code_cnt",
        &["year", "code", "cnt"],
        &["year", "code"],
    ));
    let mut code_years = 0usize;
    for r in &code_rows {
        let yr = r.get("yr").and_then(|v| v.as_str()).unwrap_or("");
        let code = r.get("code").and_then(|v| v.as_str()).unwrap_or("");
        let cnt = r.get("cnt").and_then(|v| v.as_i64()).unwrap_or(0);
        if yr.is_empty() || code.is_empty() {
            continue;
        }
        let mut q = sqlx::query(&cnt_sql);
        q = q.bind(yr);
        q = q.bind(code);
        q = q.bind(cnt);
        q.execute(&mut *tx).await?;
        code_years += 1;
    }
    tx.commit().await?;
    crate::modules::data_admin::invalidate_kline_cache();
    Ok((years.len(), code_years))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_normalization() {
        assert_eq!(
            normalize_url("postgresql://u:p@h:5432/db"),
            "postgres://u:p@h:5432/db"
        );
        assert_eq!(
            normalize_url("postgresql+psycopg2://u:p@h:5432/db"),
            "postgres://u:p@h:5432/db"
        );
        assert_eq!(
            normalize_url("mysql+mysqlconnector://u:p@h:3306/db?charset=utf8mb4"),
            "mysql://u:p@h:3306/db?charset=utf8mb4"
        );
        assert_eq!(normalize_url("mariadb://u@h/db"), "mysql://u@h/db");
        assert_eq!(normalize_url("sqlite:///tmp/a.db"), "sqlite:///tmp/a.db");
        assert_eq!(
            dialect_of_url("postgresql+psycopg2://u@h/db").unwrap(),
            Dialect::Postgres
        );
        assert_eq!(dialect_name(Dialect::Postgres), "postgresql");
    }

    #[test]
    fn dialect_detection() {
        assert_eq!(
            dialect_of_url("sqlite:///tmp/a.db").unwrap(),
            Dialect::Sqlite
        );
        assert_eq!(
            dialect_of_url("mysql://root@127.0.0.1:3306/oneday").unwrap(),
            Dialect::MySql
        );
        assert_eq!(
            dialect_of_url("postgres://postgres@127.0.0.1:5432/oneday").unwrap(),
            Dialect::Postgres
        );
        assert_eq!(
            dialect_of_url("postgresql://postgres@127.0.0.1:5432/oneday").unwrap(),
            Dialect::Postgres
        );
        assert!(dialect_of_url("http://example.com").is_err());
    }

    #[test]
    fn postgres_placeholders_skip_literals() {
        assert_eq!(
            placeholders_to_postgres("SELECT * FROM t WHERE a = ? AND b = '?' AND c = ?"),
            "SELECT * FROM t WHERE a = $1 AND b = '?' AND c = $2"
        );
        assert_eq!(
            placeholders_to_postgres("INSERT INTO t (a, b) VALUES (?, ?)"),
            "INSERT INTO t (a, b) VALUES ($1, $2)"
        );
    }

    #[test]
    fn aggregate_wrapping() {
        assert_eq!(
            wrap_aggregates(
                "SELECT SUM(amount) AS s, AVG(pct) AS a, COUNT(*) AS n FROM t",
                "DOUBLE"
            ),
            "SELECT CAST(SUM(amount) AS DOUBLE) AS s, CAST(AVG(pct) AS DOUBLE) AS a, COUNT(*) AS n FROM t"
        );
        // 嵌套在 ROUND 内
        assert_eq!(
            wrap_aggregates(
                "SELECT ROUND(AVG(x) * 100, 1) AS v FROM t",
                "DOUBLE PRECISION"
            ),
            "SELECT ROUND(CAST(AVG(x) AS DOUBLE PRECISION) * 100, 1) AS v FROM t"
        );
        // 字符串字面量里的 SUM( 不应改写
        assert_eq!(
            wrap_aggregates("SELECT 'SUM(x)' AS s, SUM(y) AS v FROM t", "DOUBLE"),
            "SELECT 'SUM(x)' AS s, CAST(SUM(y) AS DOUBLE) AS v FROM t"
        );
        // 非 SUM/AVG 标识符（CHECKSUM）不动
        assert_eq!(
            wrap_aggregates("SELECT CHECKSUM(a) FROM t", "DOUBLE"),
            "SELECT CHECKSUM(a) FROM t"
        );
    }

    #[test]
    fn pg_round_rewrite() {
        assert_eq!(
            rewrite_pg_round("SELECT ROUND(AVG(x), 2) AS v FROM t"),
            "SELECT CAST(ROUND(CAST(AVG(x) AS NUMERIC), 2) AS DOUBLE PRECISION) AS v FROM t"
        );
        assert_eq!(
            rewrite_pg_round("SELECT ROUND(x, 1), ROUND(y) FROM t"),
            "SELECT CAST(ROUND(CAST(x AS NUMERIC), 1) AS DOUBLE PRECISION), ROUND(y) FROM t"
        );
    }

    #[test]
    fn dialect_sql_per_dialect() {
        let sql = "SELECT ROUND(AVG(a), 1) AS v FROM t WHERE id = ?";
        assert_eq!(dialect_sql_for(Dialect::Sqlite, sql), sql);
        assert_eq!(
            dialect_sql_for(Dialect::MySql, sql),
            "SELECT ROUND(CAST(AVG(a) AS DOUBLE), 1) AS v FROM t WHERE id = ?"
        );
        assert_eq!(
            dialect_sql_for(Dialect::Postgres, sql),
            "SELECT CAST(ROUND(CAST(CAST(AVG(a) AS DOUBLE PRECISION) AS NUMERIC), 1) AS DOUBLE PRECISION) AS v FROM t WHERE id = $1"
        );
    }

    #[test]
    fn upsert_sql_per_dialect() {
        let cols = ["ts_code", "name", "rank"];
        let keys = ["ts_code"];
        let sqlite = upsert_sql_for(Dialect::Sqlite, "t", &cols, &keys);
        assert_eq!(
            sqlite,
            "INSERT INTO \"t\" (\"ts_code\", \"name\", \"rank\") VALUES (?, ?, ?) \
             ON CONFLICT(\"ts_code\") DO UPDATE SET \"name\" = excluded.\"name\", \"rank\" = excluded.\"rank\""
        );
        let mysql = upsert_sql_for(Dialect::MySql, "t", &cols, &keys);
        assert_eq!(
            mysql,
            "INSERT INTO `t` (`ts_code`, `name`, `rank`) VALUES (?, ?, ?) \
             ON DUPLICATE KEY UPDATE `name` = VALUES(`name`), `rank` = VALUES(`rank`)"
        );
        let pg = upsert_sql_for(Dialect::Postgres, "t", &cols, &keys);
        assert_eq!(
            pg,
            "INSERT INTO \"t\" (\"ts_code\", \"name\", \"rank\") VALUES (?, ?, ?) \
             ON CONFLICT(\"ts_code\") DO UPDATE SET \"name\" = excluded.\"name\", \"rank\" = excluded.\"rank\""
        );
    }

    #[test]
    fn upsert_sql_without_non_key_columns() {
        let mysql = upsert_sql_for(Dialect::MySql, "t", &["code"], &["code"]);
        assert_eq!(
            mysql,
            "INSERT INTO `t` (`code`) VALUES (?) ON DUPLICATE KEY UPDATE `code` = `code`"
        );
        let pg = upsert_sql_for(Dialect::Postgres, "t", &["code"], &["code"]);
        assert_eq!(pg, "INSERT INTO \"t\" (\"code\") VALUES (?)");
    }

    #[test]
    fn split_ddl_statements() {
        let script =
            "-- comment;\nCREATE TABLE IF NOT EXISTS a (\n  x TEXT DEFAULT ';',\n  y INTEGER\n);\n\
                      CREATE INDEX IF NOT EXISTS idx_a ON a (x);\n";
        let stmts = split_sql_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].starts_with("CREATE TABLE"));
        assert!(stmts[0].contains("DEFAULT ';'"));
        assert!(stmts[1].starts_with("CREATE INDEX"));
    }

    #[test]
    fn quote_ident_per_dialect() {
        assert_eq!(quote_ident_for(Dialect::MySql, "rank"), "`rank`");
        assert_eq!(quote_ident_for(Dialect::Sqlite, "rank"), "\"rank\"");
        assert_eq!(quote_ident_for(Dialect::Postgres, "rank"), "\"rank\"");
    }

    #[tokio::test]
    async fn legacy_schema_auto_migrates_without_data_loss() {
        sqlx::any::install_default_drivers();
        set_dialect(Dialect::Sqlite);
        let path = std::env::temp_dir().join(format!(
            "oneday-rs-migrate-test-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .expect("connect temp sqlite");
        for sql in [
            "CREATE TABLE diary (id INTEGER PRIMARY KEY AUTOINCREMENT, date TEXT UNIQUE NOT NULL, mood TEXT)",
            "INSERT INTO diary(date, mood) VALUES ('2024-01-01', 'climax')",
            "CREATE TABLE track_pool (id INTEGER PRIMARY KEY AUTOINCREMENT, code TEXT, archived INTEGER DEFAULT 0)",
            "CREATE INDEX idx_track_pool_archived_status ON track_pool(archived)",
            "CREATE TABLE signals (id INTEGER PRIMARY KEY)",
            "CREATE TABLE daily_kline (date TEXT)",
        ] {
            sqlx::query(sql)
                .execute(&pool)
                .await
                .expect("seed legacy schema");
        }

        migrate_legacy(&pool).await.expect("migrate legacy");
        ensure_indexes(&pool).await.expect("ensure indexes");

        assert!(column_exists(&pool, "diary", "profit_pct").await.unwrap());
        assert!(!column_exists(&pool, "track_pool", "archived")
            .await
            .unwrap());
        assert!(!table_exists(&pool, "signals").await.unwrap());
        assert!(
            !index_exists(&pool, "track_pool", "idx_track_pool_archived_status")
                .await
                .unwrap()
        );
        assert!(index_exists(&pool, "daily_kline", "idx_daily_kline_date")
            .await
            .unwrap());
        let kept = fetch_scalar_str(
            &pool,
            "SELECT mood FROM diary WHERE date = ?",
            &[t("2024-01-01")],
        )
        .await
        .unwrap();
        assert_eq!(kept.as_deref(), Some("climax"));

        // 再次执行必须幂等（模拟每次启动）
        migrate_legacy(&pool).await.expect("second migrate");
        ensure_indexes(&pool).await.expect("second ensure indexes");
        pool.close().await;
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn upsert_filters_columns_defaults_conflict_keys_and_groups_rows() {
        use serde_json::json;
        sqlx::any::install_default_drivers();
        set_dialect(Dialect::Sqlite);
        let path = std::env::temp_dir().join(format!(
            "oneday-rs-upsert-test-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .expect("connect temp sqlite");
        for sql in [
            "CREATE TABLE upsert_pk (code TEXT PRIMARY KEY, name TEXT, val INTEGER)",
            "CREATE TABLE upsert_uniq (code TEXT NOT NULL, day TEXT NOT NULL, val INTEGER, UNIQUE(code, day))",
            "CREATE TABLE upsert_only_pk (code TEXT PRIMARY KEY)",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        // 未知列裁剪 + 缺省冲突键（主键）+ 更新已有行
        let row1 = json_map([
            ("code", json!("000001")),
            ("name", json!("平安银行")),
            ("val", json!(1)),
            ("unknown_col", json!("drop-me")),
        ]);
        upsert_row(&pool, "upsert_pk", &row1, &[]).await.unwrap();
        upsert_row(
            &pool,
            "upsert_pk",
            &json_map([("code", json!("000001")), ("val", json!(2))]),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            fetch_scalar_f64(
                &pool,
                "SELECT val FROM upsert_pk WHERE code = ?",
                &[t("000001")]
            )
            .await
            .unwrap(),
            Some(2.0)
        );
        assert_eq!(
            fetch_scalar_str(
                &pool,
                "SELECT name FROM upsert_pk WHERE code = ?",
                &[t("000001")]
            )
            .await
            .unwrap()
            .as_deref(),
            Some("平安银行")
        );
        // 无主键表退到首个唯一约束
        upsert_row(
            &pool,
            "upsert_uniq",
            &json_map([
                ("code", json!("600000")),
                ("day", json!("20260101")),
                ("val", json!(5)),
            ]),
            &[],
        )
        .await
        .unwrap();
        upsert_row(
            &pool,
            "upsert_uniq",
            &json_map([
                ("code", json!("600000")),
                ("day", json!("20260101")),
                ("val", json!(6)),
            ]),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            count(&pool, "SELECT COUNT(*) FROM upsert_uniq", &[])
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            fetch_scalar_f64(
                &pool,
                "SELECT val FROM upsert_uniq WHERE code = ? AND day = ?",
                &[t("600000"), t("20260101")]
            )
            .await
            .unwrap(),
            Some(6.0)
        );
        // 批量 upsert：异构列分组写入
        upsert_many(
            &pool,
            "upsert_pk",
            &[
                json_map([("code", json!("000002")), ("name", json!("万科A"))]),
                json_map([("code", json!("000003")), ("val", json!(7))]),
                json_map([
                    ("code", json!("000001")),
                    ("val", json!(9)),
                    ("extra", json!(1)),
                ]),
            ],
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            count(&pool, "SELECT COUNT(*) FROM upsert_pk", &[])
                .await
                .unwrap(),
            3
        );
        assert_eq!(
            fetch_scalar_f64(
                &pool,
                "SELECT val FROM upsert_pk WHERE code = ?",
                &[t("000001")]
            )
            .await
            .unwrap(),
            Some(9.0)
        );
        // 仅键列：SQLite/PG 普通 INSERT，唯一冲突应报错（对齐 Python）
        upsert_row(
            &pool,
            "upsert_only_pk",
            &json_map([("code", json!("600000"))]),
            &[],
        )
        .await
        .unwrap();
        assert!(upsert_row(
            &pool,
            "upsert_only_pk",
            &json_map([("code", json!("600000"))]),
            &[],
        )
        .await
        .is_err());
        pool.close().await;
        let _ = std::fs::remove_file(&path);
    }
}
