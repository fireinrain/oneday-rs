//! 跨数据库数据迁移（对齐 Python `app/data/db_migrate.py` 与 `scripts/migrate_db.py`）。
//!
//! - 源/目标均支持 SQLite / MySQL / PostgreSQL；
//! - 目标库自动建表 / 补列 / 补索引（`--no-migrate` 可关闭）；
//! - 按表流式读取、分批写入，主键/唯一键冲突跳过（可重复执行/断点续跑）；
//! - 只复制源库存在且属于当前业务 schema 的列，废弃列跳过；
//! - 迁移后逐表校验行数；PostgreSQL 迁移后重置自增序列。
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde_json::Value;
use sqlx::any::{Any, AnyArguments, AnyPoolOptions};
use sqlx::AnyPool;

use crate::db::{self, Dialect};

#[derive(Debug, Clone)]
pub struct TableDef {
    pub name: String,
    pub columns: Vec<(String, String)>,
    pub pk: Vec<String>,
}

impl TableDef {
    fn column_type(&self, col: &str) -> &str {
        self.columns
            .iter()
            .find(|(c, _)| c == col)
            .map(|(_, t)| t.as_str())
            .unwrap_or("TEXT")
    }
}

/// 解析内嵌 SQLite 基线 schema 得到业务表/列/主键定义（与 `app/data/tables.py` 一致）。
pub fn business_schema() -> Vec<TableDef> {
    fn split_top_level(text: &str) -> Vec<String> {
        let mut parts = Vec::new();
        let mut cur = String::new();
        let mut depth = 0i32;
        let mut in_str = false;
        for ch in text.chars() {
            if ch == '\'' {
                in_str = !in_str;
                cur.push(ch);
                continue;
            }
            if !in_str {
                match ch {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    ',' if depth == 0 => {
                        parts.push(cur.clone());
                        cur.clear();
                        continue;
                    }
                    _ => {}
                }
            }
            cur.push(ch);
        }
        if !cur.trim().is_empty() {
            parts.push(cur);
        }
        parts
    }
    fn add_columns(t: &mut TableDef, text: &str) {
        for seg in split_top_level(text) {
            let seg = seg.trim();
            if seg.is_empty() {
                continue;
            }
            let upper = seg.to_ascii_uppercase();
            if upper.starts_with("PRIMARY KEY") {
                if let (Some(a), Some(b)) = (seg.find('('), seg.rfind(')')) {
                    t.pk = seg[a + 1..b]
                        .split(',')
                        .map(|s| s.trim().trim_matches('"').trim_matches('`').to_string())
                        .collect();
                }
                continue;
            }
            if upper.starts_with("UNIQUE")
                || upper.starts_with("FOREIGN")
                || upper.starts_with("CHECK")
                || upper.starts_with("CONSTRAINT")
            {
                continue;
            }
            let mut it = seg.splitn(2, char::is_whitespace);
            let col = it
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .trim_matches('`')
                .to_string();
            if col.is_empty() {
                continue;
            }
            let ty = it
                .next()
                .unwrap_or("TEXT")
                .split_whitespace()
                .next()
                .unwrap_or("TEXT")
                .to_string();
            if upper.contains("PRIMARY KEY") {
                t.pk.push(col.clone());
            }
            t.columns.push((col, ty));
        }
    }
    let src = include_str!("../migrations/001_schema.sql");
    let mut out = Vec::new();
    let mut cur: Option<TableDef> = None;
    for raw in src.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("CREATE TABLE IF NOT EXISTS ") {
            let name = rest
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .trim_matches('`')
                .to_string();
            cur = Some(TableDef {
                name,
                columns: Vec::new(),
                pk: Vec::new(),
            });
            continue;
        }
        let Some(t) = cur.as_mut() else { continue };
        if let Some(pos) = line.find(");") {
            let body = line[..pos].trim_start_matches(',').trim();
            if !body.is_empty() {
                add_columns(t, body);
            }
            out.push(cur.take().unwrap());
            continue;
        }
        if line.is_empty() || line.starts_with("--") {
            continue;
        }
        add_columns(t, line.trim_end_matches(','));
    }
    out
}

#[derive(Debug, Clone)]
pub struct TableReport {
    pub name: String,
    pub columns: Vec<String>,
    pub rows: usize,
    pub source_count: i64,
    pub target_count: i64,
    pub seconds: f64,
    pub ok: bool,
}

#[derive(Debug, Clone)]
pub struct MigrationReport {
    pub source_dialect: String,
    pub target_dialect: String,
    pub tables: Vec<TableReport>,
    pub skipped_source_tables: Vec<String>,
    pub skipped_source_columns: BTreeMap<String, Vec<String>>,
    pub verified: bool,
    pub mismatches: Vec<String>,
    pub seconds: f64,
}

impl MigrationReport {
    pub fn ok(&self) -> bool {
        self.mismatches.is_empty() && self.tables.iter().all(|t| t.ok)
    }
    pub fn total_rows(&self) -> usize {
        self.tables.iter().map(|t| t.rows).sum()
    }
}

fn mask_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let Some((userinfo, host)) = rest.split_once('@') else {
        return url.to_string();
    };
    let masked = match userinfo.split_once(':') {
        Some((u, _)) => format!("{u}:***"),
        None => userinfo.to_string(),
    };
    format!("{scheme}://{masked}@{host}")
}

fn install_drivers() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(sqlx::any::install_default_drivers);
}

fn sqlite_path(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("sqlite:") {
        return None;
    }
    let rest = &url["sqlite:".len()..];
    let rest = rest.split('?').next().unwrap_or(rest);
    if rest.is_empty() || rest == ":memory:" {
        return None;
    }
    if let Some(r) = rest.strip_prefix("///") {
        // sqlite:///rel（相对当前目录）或 sqlite:////abs（绝对路径）
        if r.starts_with('/') {
            Some(r.to_string())
        } else if rest.starts_with("////") {
            Some(format!("/{r}"))
        } else {
            Some(r.to_string())
        }
    } else if let Some(r) = rest.strip_prefix("//") {
        Some(r.to_string())
    } else {
        Some(rest.to_string())
    }
}

async fn open_pool(url: &str, d: Dialect, create: bool) -> Result<AnyPool, String> {
    install_drivers();
    let mut connect_url = db::normalize_url(url);
    if d == Dialect::Sqlite && create && !connect_url.contains("mode=") {
        if connect_url.contains('?') {
            connect_url.push_str("&mode=rwc");
        } else {
            connect_url.push_str("?mode=rwc");
        }
    }
    AnyPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(30))
        .connect(&connect_url)
        .await
        .map_err(|e| e.to_string())
}

fn quote(d: Dialect, name: &str) -> String {
    db::quote_ident_for(d, name)
}

fn normalize_known_url(url: &str) -> String {
    let n = db::normalize_url(url);
    // sqlite 相对/绝对路径原样保留
    n
}

async fn table_names(pool: &AnyPool, d: Dialect) -> Result<Vec<String>, String> {
    let sql = match d {
        Dialect::Sqlite => {
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
        }
        Dialect::MySql => {
            "SELECT table_name AS name FROM information_schema.tables WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE' ORDER BY table_name"
        }
        Dialect::Postgres => {
            "SELECT table_name::text AS name FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE' ORDER BY table_name"
        }
    };
    let rows = sqlx::query(sql)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            db::row_to_map(r)
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect())
}

async fn table_columns(pool: &AnyPool, d: Dialect, table: &str) -> Result<Vec<String>, String> {
    match d {
        Dialect::Sqlite => {
            let sql = format!("PRAGMA table_info({})", quote(d, table));
            let rows = sqlx::query(&sql)
                .fetch_all(pool)
                .await
                .map_err(|e| e.to_string())?;
            let mut items: Vec<(i64, String)> = Vec::new();
            for r in &rows {
                let m = db::row_to_map(r);
                let cid = m.get("cid").and_then(Value::as_i64).unwrap_or(0);
                if let Some(n) = m.get("name").and_then(Value::as_str) {
                    items.push((cid, n.to_string()));
                }
            }
            items.sort_by_key(|(c, _)| *c);
            Ok(items.into_iter().map(|(_, n)| n).collect())
        }
        Dialect::MySql => {
            let sql = "SELECT column_name AS name FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = ? ORDER BY ordinal_position";
            let sql = db::dialect_sql_for(d, sql);
            let rows = sqlx::query(&sql)
                .bind(table)
                .fetch_all(pool)
                .await
                .map_err(|e| e.to_string())?;
            Ok(rows
                .iter()
                .filter_map(|r| {
                    db::row_to_map(r)
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect())
        }
        Dialect::Postgres => {
            let sql = "SELECT column_name::text AS name FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position";
            let rows = sqlx::query(sql)
                .bind(table)
                .fetch_all(pool)
                .await
                .map_err(|e| e.to_string())?;
            Ok(rows
                .iter()
                .filter_map(|r| {
                    db::row_to_map(r)
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect())
        }
    }
}

async fn count_rows(pool: &AnyPool, d: Dialect, table: &str) -> Result<i64, String> {
    let sql = format!("SELECT COUNT(*) AS n FROM {}", quote(d, table));
    let row = sqlx::query(&sql)
        .fetch_one(pool)
        .await
        .map_err(|e| e.to_string())?;
    let m = db::row_to_map(&row);
    Ok(m.get("n")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0))
}

fn conv_value(v: &Value, target_type: &str, table: &str, col: &str) -> Result<Value, String> {
    let ty = target_type.to_ascii_uppercase();
    let fail = |why: &str| format!("{table}.{col}: 值 {} 无法转换为 {target_type}（{why}）", v);
    if ty.starts_with("INT") || ty.starts_with("BIGINT") || ty.starts_with("SMALLINT") {
        return match v {
            Value::Null => Ok(Value::Null),
            Value::Bool(b) => Ok(Value::from(if *b { 1 } else { 0 })),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Ok(Value::from(i))
                } else if let Some(f) = n.as_f64() {
                    if f.is_finite() && f.fract() == 0.0 {
                        Ok(Value::from(f as i64))
                    } else {
                        Err(fail("非整数"))
                    }
                } else {
                    Err(fail("类型不支持"))
                }
            }
            Value::String(s) => {
                let s = s.trim();
                if s.is_empty() {
                    return Ok(Value::Null);
                }
                if let Ok(i) = s.parse::<i64>() {
                    Ok(Value::from(i))
                } else if let Ok(f) = s.parse::<f64>() {
                    if f.is_finite() && f.fract() == 0.0 {
                        Ok(Value::from(f as i64))
                    } else {
                        Err(fail("非整数"))
                    }
                } else {
                    Err(fail("非法整数"))
                }
            }
            _ => Err(fail("类型不支持")),
        };
    }
    if ty.starts_with("REAL") || ty.starts_with("FLOAT") || ty.starts_with("DOUBLE") {
        return match v {
            Value::Null => Ok(Value::Null),
            Value::Number(n) => {
                let f = n.as_f64().unwrap_or(0.0);
                if f.is_finite() {
                    Ok(Value::from(f))
                } else {
                    Ok(Value::Null)
                }
            }
            Value::Bool(b) => Ok(Value::from(if *b { 1.0 } else { 0.0 })),
            Value::String(s) => {
                let s = s.trim();
                if s.is_empty() {
                    return Ok(Value::Null);
                }
                match s.parse::<f64>() {
                    Ok(f) if f.is_finite() => Ok(Value::from(f)),
                    Ok(_) => Ok(Value::Null),
                    Err(_) => Err(fail("非法浮点数")),
                }
            }
            _ => Err(fail("类型不支持")),
        };
    }
    // TEXT / VARCHAR 等
    match v {
        Value::Null | Value::String(_) => Ok(v.clone()),
        Value::Bool(b) => Ok(Value::String(if *b { "True" } else { "False" }.into())),
        other => Ok(Value::String(other.to_string())),
    }
}

/// 生成单个单元格的 SQL 片段：NULL 直接内联 `NULL`；非空绑定按方言返回占位符。
fn cell_placeholder(d: Dialect, next_bind: &mut usize, is_null: bool) -> Option<String> {
    if is_null {
        return None;
    }
    let p = match d {
        Dialect::Postgres => format!("${next_bind}"),
        _ => "?".to_string(),
    };
    *next_bind += 1;
    Some(p)
}

fn bind_json<'q>(
    q: sqlx::query::Query<'q, Any, AnyArguments<'q>>,
    v: &'q Value,
) -> sqlx::query::Query<'q, Any, AnyArguments<'q>> {
    match v {
        Value::Null => q.bind(Option::<String>::None),
        Value::Bool(b) => q.bind(if *b { 1i64 } else { 0i64 }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                q.bind(i)
            } else {
                q.bind(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => q.bind(s.as_str()),
        other => q.bind(other.to_string()),
    }
}

async fn flush_batch(
    dst: &AnyPool,
    d: Dialect,
    table: &str,
    cols: &[String],
    rows: &[Vec<Value>],
) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let col_list = cols
        .iter()
        .map(|c| quote(d, c))
        .collect::<Vec<_>>()
        .join(", ");
    // NULL 直接内联为 SQL NULL，避免 sqlx Any 把 Option<String>::None 绑定成 TEXT
    // 导致 PostgreSQL 对 bigint/double 列报 "expression is of type text"。
    let mut bind_vals: Vec<&Value> = Vec::new();
    let mut next_bind = 1usize;
    let mut row_sql: Vec<String> = Vec::with_capacity(rows.len());
    for r in rows {
        let mut cells: Vec<String> = Vec::with_capacity(r.len());
        for v in r {
            if let Some(ph) = cell_placeholder(d, &mut next_bind, v.is_null()) {
                cells.push(ph);
                bind_vals.push(v);
            } else {
                cells.push("NULL".to_string());
            }
        }
        row_sql.push(format!("({})", cells.join(", ")));
    }
    let mut sql = format!(
        "INSERT INTO {} ({col_list}) VALUES {}",
        quote(d, table),
        row_sql.join(", ")
    );
    match d {
        Dialect::MySql => {
            let first = quote(d, cols.first().map(String::as_str).unwrap_or("id"));
            sql.push_str(&format!(" ON DUPLICATE KEY UPDATE {first} = {first}"));
        }
        _ => sql.push_str(" ON CONFLICT DO NOTHING"),
    }
    let mut q = sqlx::query(&sql);
    for v in bind_vals {
        q = bind_json(q, v);
    }
    q.execute(dst).await.map_err(|e| e.to_string())?;
    Ok(())
}

async fn reset_pg_sequences(pool: &AnyPool, defs: &[&TableDef]) -> Result<(), String> {
    for t in defs {
        if t.pk.len() != 1 {
            continue;
        }
        let col = &t.pk[0];
        let ty = t.column_type(col).to_ascii_uppercase();
        if !(ty.contains("INT")) {
            continue;
        }
        let seq_sql = format!(
            "SELECT pg_get_serial_sequence('{}', '{}') AS seq",
            t.name.replace('\'', "''"),
            col.replace('\'', "''")
        );
        let seq = match sqlx::query(&seq_sql).fetch_one(pool).await {
            Ok(r) => db::row_to_map(&r)
                .get("seq")
                .and_then(Value::as_str)
                .map(str::to_string),
            Err(_) => None,
        };
        let Some(seq) = seq else { continue };
        let max_sql = format!(
            "SELECT MAX({}) AS m FROM {}",
            quote(Dialect::Postgres, col),
            quote(Dialect::Postgres, &t.name)
        );
        let row = sqlx::query(&max_sql)
            .fetch_one(pool)
            .await
            .map_err(|e| e.to_string())?;
        let max_v = db::row_to_map(&row)
            .get("m")
            .cloned()
            .unwrap_or(Value::Null);
        let (sql, bind_max, bind_flag) = if max_v.is_null() {
            ("SELECT setval($1::regclass, $2, false)", 1i64, false)
        } else {
            let m = max_v
                .as_i64()
                .or_else(|| max_v.as_f64().map(|f| f as i64))
                .unwrap_or(0);
            ("SELECT setval($1::regclass, $2, true)", m, true)
        };
        let q = sqlx::query(sql).bind(&seq).bind(bind_max).bind(bind_flag);
        q.execute(pool).await.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 按表流式复制数据；返回处理的源行数。
#[allow(clippy::too_many_arguments)]
async fn copy_table(
    src: &AnyPool,
    dst: &AnyPool,
    src_d: Dialect,
    dst_d: Dialect,
    def: &TableDef,
    columns: &[String],
    batch: i64,
    mut on_progress: impl FnMut(&str, usize),
) -> Result<usize, String> {
    let row_batch = (batch.max(1) as usize).min((12000 / columns.len().max(1)).max(1));
    let select_sql = format!(
        "SELECT {} FROM {}",
        columns
            .iter()
            .map(|c| quote(src_d, c))
            .collect::<Vec<_>>()
            .join(", "),
        quote(src_d, &def.name)
    );
    let mut stream = sqlx::query(&select_sql).fetch(src);
    let mut buf: Vec<Vec<Value>> = Vec::with_capacity(row_batch);
    let mut rows_done = 0usize;
    let mut rows_since_progress = 0usize;
    let mut stream_err: Option<String> = None;
    while let Some(item) = stream.next().await {
        let row = match item {
            Ok(r) => r,
            Err(e) => {
                stream_err = Some(format!(
                    "表 {} 读取失败（已处理 {} 行）：{}",
                    def.name,
                    rows_done,
                    e.to_string().chars().take(400).collect::<String>()
                ));
                break;
            }
        };
        let m = db::row_to_map(&row);
        let mut vals = Vec::with_capacity(columns.len());
        for c in columns {
            let raw = m.get(c).cloned().unwrap_or(Value::Null);
            match conv_value(&raw, def.column_type(c), &def.name, c) {
                Ok(v) => vals.push(v),
                Err(e) => return Err(e),
            }
        }
        buf.push(vals);
        if buf.len() >= row_batch {
            let n = buf.len();
            flush_batch(dst, dst_d, &def.name, columns, &buf)
                .await
                .map_err(|e| {
                    format!(
                        "表 {} 写入失败（已处理 {} 行）：{}",
                        def.name,
                        rows_done,
                        e.chars().take(400).collect::<String>()
                    )
                })?;
            buf.clear();
            rows_done += n;
            rows_since_progress += n;
            if rows_since_progress >= row_batch {
                on_progress(&def.name, rows_done);
                rows_since_progress = 0;
            }
        }
    }
    if let Some(e) = stream_err {
        return Err(e);
    }
    if !buf.is_empty() {
        let n = buf.len();
        flush_batch(dst, dst_d, &def.name, columns, &buf)
            .await
            .map_err(|e| {
                format!(
                    "表 {} 写入失败（已处理 {} 行）：{}",
                    def.name,
                    rows_done,
                    e.chars().take(400).collect::<String>()
                )
            })?;
        rows_done += n;
        on_progress(&def.name, rows_done);
    }
    Ok(rows_done)
}

/// 跨数据库迁移主函数（对齐 Python `migrate_database`）。
pub async fn migrate_database(
    source_url: &str,
    target_url: &str,
    batch: i64,
    create_schema: bool,
    verify: bool,
    only_tables: Option<Vec<String>>,
    mut progress: impl FnMut(&str, &BTreeMap<String, String>),
) -> Result<MigrationReport, String> {
    if batch < 1 {
        return Err("batch 必须 >= 1".into());
    }
    let src_d = db::dialect_of_url(source_url).map_err(|e| e.message().to_string())?;
    let dst_d = db::dialect_of_url(target_url).map_err(|e| e.message().to_string())?;
    let src_url = normalize_known_url(source_url);
    let dst_url = normalize_known_url(target_url);
    if src_url == dst_url {
        return Err("源库与目标库是同一个连接串，无需迁移".into());
    }
    if src_d == Dialect::Sqlite {
        if let Some(p) = sqlite_path(&src_url) {
            if !std::path::Path::new(&p).exists() {
                return Err(format!(
                    "源库不存在: {p}（绝对路径请写成 sqlite:////abs/path/stock.db）"
                ));
            }
        }
    }
    if dst_d == Dialect::Sqlite {
        if let Some(p) = sqlite_path(&dst_url) {
            if let Some(parent) = std::path::Path::new(&p).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
    }
    let started = Instant::now();
    let src = open_pool(&src_url, src_d, false).await.map_err(|e| {
        format!(
            "打开数据库失败: {}",
            e.chars().take(300).collect::<String>()
        )
    })?;
    let dst = open_pool(&dst_url, dst_d, true).await.map_err(|e| {
        format!(
            "打开数据库失败: {}",
            e.chars().take(300).collect::<String>()
        )
    })?;

    let known_all = business_schema();
    let known: BTreeMap<String, &TableDef> =
        known_all.iter().map(|t| (t.name.clone(), t)).collect();
    let src_tables: BTreeSet<String> = table_names(&src, src_d)
        .await
        .map_err(|e| format!("打开数据库失败: {e}"))?
        .into_iter()
        .collect();
    let mut selected: Vec<&TableDef> = Vec::new();
    let mut skipped_tables: Vec<String> = Vec::new();
    let only_tables: Option<Vec<String>> = only_tables
        .map(|v| {
            v.into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    if let Some(wanted) = &only_tables {
        {
            let unknown: Vec<&String> = wanted.iter().filter(|t| !known.contains_key(*t)).collect();
            if !unknown.is_empty() {
                return Err(format!(
                    "未知表名: {}",
                    unknown
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            let missing: Vec<&String> =
                wanted.iter().filter(|t| !src_tables.contains(*t)).collect();
            if !missing.is_empty() {
                return Err(format!(
                    "源库中不存在这些表: {}",
                    missing
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            for t in wanted {
                selected.push(known[t]);
            }
        }
    }
    if selected.is_empty() && only_tables.is_none() {
        for t in &known_all {
            if src_tables.contains(&t.name) {
                selected.push(t);
            }
        }
        skipped_tables = src_tables
            .iter()
            .filter(|t| !known.contains_key(*t))
            .cloned()
            .collect();
    }
    if selected.is_empty() {
        return Err("源库中没有可迁移的业务表".into());
    }
    let mut info = BTreeMap::new();
    info.insert("source".to_string(), mask_url(&src_url));
    info.insert("target".to_string(), mask_url(&dst_url));
    info.insert(
        "tables".to_string(),
        selected
            .iter()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>()
            .join(","),
    );
    progress("start", &info);
    if create_schema {
        progress("schema", &BTreeMap::new());
        db::set_dialect(dst_d);
        db::ensure_schema(&dst).await.map_err(|e| {
            format!(
                "目标库建表失败: {}",
                e.message().chars().take(400).collect::<String>()
            )
        })?;
    }
    let dst_tables: BTreeSet<String> = table_names(&dst, dst_d)
        .await
        .map_err(|e| format!("打开数据库失败: {e}"))?
        .into_iter()
        .collect();
    let mut plan: Vec<(&TableDef, Vec<String>)> = Vec::new();
    let mut skipped_cols: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in &selected {
        if !dst_tables.contains(&t.name) {
            return Err(format!(
                "目标库缺少表 {}（可去掉 --no-migrate 让工具自动建表）",
                t.name
            ));
        }
        let src_cols: BTreeSet<String> = table_columns(&src, src_d, &t.name)
            .await
            .map_err(|e| format!("打开数据库失败: {e}"))?
            .into_iter()
            .collect();
        let known_cols: BTreeSet<String> = t.columns.iter().map(|(c, _)| c.clone()).collect();
        let extra_src: Vec<String> = src_cols
            .iter()
            .filter(|c| !known_cols.contains(*c))
            .cloned()
            .collect();
        if !extra_src.is_empty() {
            skipped_cols.insert(t.name.clone(), extra_src);
        }
        let dst_cols: BTreeSet<String> = table_columns(&dst, dst_d, &t.name)
            .await
            .map_err(|e| format!("打开数据库失败: {e}"))?
            .into_iter()
            .collect();
        let cols: Vec<String> = t
            .columns
            .iter()
            .map(|(c, _)| c.clone())
            .filter(|c| src_cols.contains(c) && dst_cols.contains(c))
            .collect();
        if cols.is_empty() {
            return Err(format!("表 {} 源库与目标库没有可复制的公共列", t.name));
        }
        plan.push((t, cols));
    }
    let mut reports: Vec<TableReport> = Vec::new();
    for (idx, (t, cols)) in plan.iter().enumerate() {
        let mut info = BTreeMap::new();
        info.insert("table".to_string(), t.name.clone());
        info.insert("index".to_string(), (idx + 1).to_string());
        info.insert("total".to_string(), plan.len().to_string());
        info.insert("columns".to_string(), cols.join(","));
        progress("table_start", &info);
        let t_start = Instant::now();
        let rows = copy_table(&src, &dst, src_d, dst_d, t, cols, batch, |tname, n| {
            let mut i = BTreeMap::new();
            i.insert("table".to_string(), tname.to_string());
            i.insert("rows".to_string(), n.to_string());
            progress("rows", &i);
        })
        .await
        .map_err(|e| format!("迁移失败: {e}"))?;
        let mut info = BTreeMap::new();
        info.insert("table".to_string(), t.name.clone());
        info.insert("rows".to_string(), rows.to_string());
        info.insert(
            "seconds".to_string(),
            format!("{:.3}", t_start.elapsed().as_secs_f64()),
        );
        progress("table_done", &info);
        reports.push(TableReport {
            name: t.name.clone(),
            columns: cols.clone(),
            rows,
            source_count: 0,
            target_count: 0,
            seconds: t_start.elapsed().as_secs_f64(),
            ok: true,
        });
    }
    if dst_d == Dialect::Postgres {
        let defs: Vec<&TableDef> = plan.iter().map(|(t, _)| *t).collect();
        reset_pg_sequences(&dst, &defs)
            .await
            .map_err(|e| format!("迁移失败: {e}"))?;
    }
    let mut mismatches = Vec::new();
    if verify {
        progress("verify", &BTreeMap::new());
        for (tr, (t, _)) in reports.iter_mut().zip(plan.iter()) {
            tr.source_count = count_rows(&src, src_d, &t.name)
                .await
                .map_err(|e| format!("迁移失败: {e}"))?;
            tr.target_count = count_rows(&dst, dst_d, &t.name)
                .await
                .map_err(|e| format!("迁移失败: {e}"))?;
            tr.ok = tr.source_count == tr.target_count;
            if !tr.ok {
                mismatches.push(tr.name.clone());
            }
        }
    }
    let report = MigrationReport {
        source_dialect: db::dialect_name(src_d).to_string(),
        target_dialect: db::dialect_name(dst_d).to_string(),
        tables: reports,
        skipped_source_tables: skipped_tables,
        skipped_source_columns: skipped_cols,
        verified: mismatches.is_empty(),
        mismatches,
        seconds: started.elapsed().as_secs_f64(),
    };
    Ok(report)
}

/// CLI 入口：`oneday-rs migrate-db --from ... --to ...`（对齐 `scripts/migrate_db.py`）。
pub async fn run_cli(args: &[String]) -> i32 {
    let mut src = None;
    let mut dst = None;
    let mut batch: i64 = 500;
    let mut create_schema = true;
    let mut verify = true;
    let mut tables: Option<Vec<String>> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                i += 1;
                src = args.get(i).cloned();
            }
            "--to" => {
                i += 1;
                dst = args.get(i).cloned();
            }
            "--batch" => {
                i += 1;
                batch = args.get(i).and_then(|s| s.parse().ok()).unwrap_or_else(|| {
                    eprintln!("迁移失败: --batch 需要整数");
                    std::process::exit(1);
                });
            }
            "--no-migrate" => create_schema = false,
            "--no-verify" => verify = false,
            "--tables" => {
                i += 1;
                let raw = args.get(i).cloned().unwrap_or_default();
                tables = Some(
                    raw.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                );
            }
            "-h" | "--help" => {
                println!("用法: oneday-rs migrate-db --from URL --to URL [--batch 500] [--no-migrate] [--no-verify] [--tables t1,t2]");
                return 0;
            }
            other => {
                eprintln!("迁移失败: 未知参数 {other}");
                return 1;
            }
        }
        i += 1;
    }
    let (Some(src), Some(dst)) = (src, dst) else {
        eprintln!("迁移失败: 必须提供 --from 与 --to");
        return 1;
    };
    let log_config = crate::config::Config::load();
    crate::logging::init(&log_config);
    let mut last_table = String::new();
    let mut last_print: i64 = 0;
    let result = migrate_database(
        &src,
        &dst,
        batch,
        create_schema,
        verify,
        tables,
        |event, info| match event {
            "start" => {
                println!("源库: {}", info.get("source").cloned().unwrap_or_default());
                println!(
                    "目标库: {}",
                    info.get("target").cloned().unwrap_or_default()
                );
                let names: Vec<&str> = info
                    .get("tables")
                    .map(|s| s.split(',').filter(|x| !x.is_empty()).collect())
                    .unwrap_or_default();
                println!("共 {} 张表待迁移", names.len());
            }
            "schema" => println!("正在确认目标库表结构（建表 / 补列 / 补索引）…"),
            "rows" => {
                let t = info.get("table").cloned().unwrap_or_default();
                let rows: i64 = info.get("rows").and_then(|s| s.parse().ok()).unwrap_or(0);
                if t != last_table || rows - last_print >= 200_000 {
                    println!("  正在迁移 {t}: {rows} 行…");
                    last_table = t;
                    last_print = rows;
                }
            }
            "table_done" => {
                let t = info.get("table").cloned().unwrap_or_default();
                let rows: i64 = info.get("rows").and_then(|s| s.parse().ok()).unwrap_or(0);
                let secs: f64 = info
                    .get("seconds")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                println!("{t:<30} {rows:>10} 行  ({secs:.1}s)");
            }
            "verify" => println!("正在校验源/目标行数…"),
            _ => {}
        },
    )
    .await;
    let report = match result {
        Ok(r) => r,
        Err(e) => {
            eprintln!("迁移失败: {e}");
            return 1;
        }
    };
    if !report.skipped_source_tables.is_empty() {
        println!(
            "跳过非业务表（不在当前 schema 中）: {}",
            report.skipped_source_tables.join(", ")
        );
    }
    for (tname, cols) in &report.skipped_source_columns {
        println!("表 {tname} 的废弃列已跳过: {}", cols.join(", "));
    }
    println!(
        "完成：{} 张表，共处理 {} 行，耗时 {:.1}s",
        report.tables.len(),
        report.total_rows(),
        report.seconds
    );
    if verify {
        if !report.mismatches.is_empty() {
            eprintln!("校验失败：以下表源/目标行数不一致：");
            for tr in report.tables.iter().filter(|t| !t.ok) {
                eprintln!(
                    "  {:<28} 源={} 目标={}",
                    tr.name, tr.source_count, tr.target_count
                );
            }
            return 1;
        }
        println!("校验通过：所有表行数一致");
    }
    if report.ok() {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_parser_finds_business_tables_and_columns() {
        let t = business_schema();
        assert_eq!(t.len(), 55);
        let diary = t.iter().find(|x| x.name == "diary").unwrap();
        assert!(diary.columns.iter().any(|(c, _)| c == "profit_pct"));
        assert_eq!(diary.pk, vec!["id".to_string()]);
        let limit = t.iter().find(|x| x.name == "limit_up_pool").unwrap();
        assert_eq!(limit.pk, vec!["date".to_string(), "code".to_string()]);
    }

    #[test]
    fn mask_url_hides_password() {
        assert_eq!(
            mask_url("postgresql://user:secret@host:5432/db"),
            "postgresql://user:***@host:5432/db"
        );
    }

    #[test]
    fn conv_handles_sqlite_dynamic_types() {
        assert_eq!(
            conv_value(&Value::String(" 42 ".into()), "INTEGER", "t", "c").unwrap(),
            Value::from(42)
        );
        assert!(conv_value(&Value::String("x".into()), "INTEGER", "t", "c").is_err());
        assert_eq!(
            conv_value(&Value::String("abc".into()), "TEXT", "t", "c").unwrap(),
            Value::String("abc".into())
        );
    }

    #[tokio::test]
    async fn sqlite_to_sqlite_schema_copy_verify_and_conflict_skip() {
        let dir =
            std::env::temp_dir().join(format!("oneday-db-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src_path = dir.join("src.db");
        let dst_path = dir.join("dst.db");
        let src_url = format!("sqlite:///{}", src_path.display());
        let dst_url = format!("sqlite:///{}", dst_path.display());
        let src_pool = open_pool(&src_url, Dialect::Sqlite, true).await.unwrap();
        db::set_dialect(Dialect::Sqlite);
        db::ensure_schema(&src_pool).await.unwrap();
        db::execute(
            &src_pool,
            "INSERT INTO meta (key, value) VALUES (?, ?)",
            &[crate::db::DbVal::text("k1"), crate::db::DbVal::text("v1")],
        )
        .await
        .unwrap();
        let dst_pool = open_pool(&dst_url, Dialect::Sqlite, true).await.unwrap();
        db::ensure_schema(&dst_pool).await.unwrap();
        db::execute(
            &dst_pool,
            "INSERT INTO meta (key, value) VALUES (?, ?)",
            &[crate::db::DbVal::text("k1"), crate::db::DbVal::text("old")],
        )
        .await
        .unwrap();
        let report = migrate_database(
            &src_url,
            &dst_url,
            500,
            true,
            true,
            Some(vec!["meta".into()]),
            |_, _| {},
        )
        .await
        .unwrap();
        assert!(report.ok());
        assert_eq!(report.tables.len(), 1);
        // 冲突跳过：目标已有 k1 保留旧值，不覆盖
        assert_eq!(
            db::count(&dst_pool, "SELECT COUNT(*) FROM meta", &[])
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            db::fetch_scalar_str(
                &dst_pool,
                "SELECT value FROM meta WHERE key = ?",
                &[crate::db::DbVal::text("k1")]
            )
            .await
            .unwrap()
            .as_deref(),
            Some("old")
        );
        // 幂等重跑仍一致
        let report2 = migrate_database(
            &src_url,
            &dst_url,
            1,
            true,
            true,
            Some(vec!["meta".into()]),
            |_, _| {},
        )
        .await
        .unwrap();
        assert!(report2.ok());
        let same = migrate_database(&src_url, &src_url, 500, true, true, None, |_, _| {}).await;
        assert!(same.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cell_placeholder_inlines_null_and_advances_bind_for_pg() {
        let mut next = 1usize;
        assert_eq!(cell_placeholder(Dialect::Postgres, &mut next, true), None);
        assert_eq!(
            cell_placeholder(Dialect::Postgres, &mut next, false).as_deref(),
            Some("$1")
        );
        assert_eq!(
            cell_placeholder(Dialect::Postgres, &mut next, false).as_deref(),
            Some("$2")
        );
        let mut next_m = 1usize;
        assert_eq!(cell_placeholder(Dialect::MySql, &mut next_m, true), None);
        assert_eq!(
            cell_placeholder(Dialect::MySql, &mut next_m, false).as_deref(),
            Some("?")
        );
    }
}
