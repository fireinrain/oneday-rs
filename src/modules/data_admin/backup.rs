//! MySQL / PostgreSQL 逻辑备份导出（对齐源 `app/data/logical_backup.py`）。
//!
//! 产物固定为三个文件（打包进 zip）：
//! - `data.sql`：逐表流式 `INSERT INTO ... VALUES (...);`，PostgreSQL 末尾附自增序列重置；
//! - `schema.sql`：当前方言完整建表 DDL（可直接在空库执行）；
//! - `manifest.json`：方言、表数、行数、各表行数与生成时间。
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::Path;

use futures::StreamExt;
use serde::Serialize;
use sqlx::AnyPool;
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::db::{self, DbVal, Dialect};

pub const APP_NAME: &str = "fight-for-stock";
pub const FORMAT_VERSION: &str = "logical-dump-v1";
const CANCEL_CHECK_EVERY: usize = 500;
const FLUSH_ROWS: usize = 500;

#[derive(Debug)]
pub enum DumpError {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for DumpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DumpError::Cancelled => f.write_str("已取消"),
            DumpError::Failed(e) => f.write_str(e),
        }
    }
}

impl From<sqlx::Error> for DumpError {
    fn from(e: sqlx::Error) -> Self {
        DumpError::Failed(e.to_string())
    }
}

impl From<std::io::Error> for DumpError {
    fn from(e: std::io::Error) -> Self {
        DumpError::Failed(e.to_string())
    }
}

impl From<crate::error::AppError> for DumpError {
    fn from(e: crate::error::AppError) -> Self {
        DumpError::Failed(e.message())
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Manifest {
    pub app: String,
    pub format: String,
    pub dialect: String,
    pub tables: usize,
    pub rows: usize,
    pub created_at: String,
    pub table_rows: BTreeMap<String, usize>,
    pub files: Vec<String>,
}

/// 转义 SQL 字符串字面量（MySQL 额外处理反斜杠与 NUL，见源 `quote_string`）。
pub fn quote_string(s: &str, mysql: bool) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if mysql {
            match ch {
                '\\' => out.push_str("\\\\"),
                '\0' => out.push_str("\\0"),
                _ => {}
            }
        }
        if ch == '\'' {
            out.push_str("''");
        } else if !(mysql && (ch == '\\' || ch == '\0')) {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Python `repr(float)` 近似：整数值保留 `.0`，指数形式补齐 `+` 与至少两位指数。
pub fn py_float_repr(v: f64) -> String {
    let s = format!("{v:?}");
    if let Some((mant, exp)) = s.split_once('e') {
        let (sign, digits) = match exp.strip_prefix('-') {
            Some(rest) => ('-', rest),
            None => ('+', exp.strip_prefix('+').unwrap_or(exp)),
        };
        let digits = if digits.len() < 2 {
            format!("0{digits}")
        } else {
            digits.to_string()
        };
        format!("{mant}e{sign}{digits}")
    } else {
        s
    }
}

/// 把驱动返回值写成可跨库执行的 SQL 字面量。
pub fn sql_literal(v: &DbVal, mysql: bool) -> String {
    match v {
        DbVal::Null => "NULL".to_string(),
        DbVal::Int(i) => i.to_string(),
        DbVal::Real(f) => {
            if f.is_finite() {
                py_float_repr(*f)
            } else {
                "NULL".to_string()
            }
        }
        DbVal::Text(s) => quote_string(s, mysql),
    }
}

fn session_preamble(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::MySql => "SET NAMES utf8mb4;\n\n",
        _ => "SET client_encoding = 'UTF8';\n\n",
    }
}

/// 同源：列出数据库用户表并按名称排序。
pub async fn dump_table_names(pool: &AnyPool) -> Result<Vec<String>, DumpError> {
    Ok(db::list_tables(pool).await?)
}

async fn pg_sequence_reset_sql(
    pool: &AnyPool,
    tables: &[String],
) -> Result<Vec<String>, DumpError> {
    let rows = db::fetch_all(
        pool,
        "SELECT c.relname::text AS table_name, a.attname::text AS column_name \
         FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         JOIN pg_attribute a ON a.attrelid = c.oid \
         WHERE n.nspname = current_schema() \
           AND c.relkind = 'r' \
           AND a.attnum > 0 AND NOT a.attisdropped \
           AND pg_get_serial_sequence(quote_ident(c.relname), a.attname) IS NOT NULL \
         ORDER BY c.relname, a.attnum",
        &[],
    )
    .await?;
    let allowed: HashSet<&str> = tables.iter().map(String::as_str).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut lines: Vec<String> = Vec::new();
    for row in rows {
        let Some(table) = row.get("table_name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(column) = row.get("column_name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !allowed.contains(table) || !seen.insert(table.to_string()) {
            continue;
        }
        let q = |name: &str| db::quote_ident_for(Dialect::Postgres, name);
        let max_sql = format!("SELECT MAX({}) FROM {}", q(column), q(table));
        // 序列本身是整数列；若该列值非整数（异常数据），沿用源 int() 抛错行为。
        let max_id: Option<i64> = match db::fetch_one(pool, &max_sql, &[]).await? {
            Some(map) => {
                let first_key = map.keys().next().cloned().unwrap_or_default();
                match map.get(&first_key) {
                    Some(serde_json::Value::Null) | None => None,
                    Some(serde_json::Value::Number(n)) => {
                        if let Some(i) = n.as_i64() {
                            Some(i)
                        } else if let Some(f) = n.as_f64() {
                            Some(f.trunc() as i64)
                        } else {
                            return Err(DumpError::Failed(format!(
                                "invalid sequence max for {table}.{column}"
                            )));
                        }
                    }
                    Some(serde_json::Value::String(s)) => {
                        let i = s.trim().parse::<i64>().map_err(|_| {
                            DumpError::Failed(format!("invalid sequence max for {table}.{column}"))
                        })?;
                        Some(i)
                    }
                    Some(other) => {
                        let i = other.to_string().trim().parse::<i64>().map_err(|_| {
                            DumpError::Failed(format!("invalid sequence max for {table}.{column}"))
                        })?;
                        Some(i)
                    }
                }
            }
            None => None,
        };
        let lit_table = quote_string(&q(table), false);
        let lit_col = quote_string(column, false);
        if let Some(max_id) = max_id {
            lines.push(format!(
                "SELECT setval(pg_get_serial_sequence({lit_table}, {lit_col}), {max_id}, true);"
            ));
        } else {
            lines.push(format!(
                "SELECT setval(pg_get_serial_sequence({lit_table}, {lit_col}), 1, false);"
            ));
        }
    }
    Ok(lines)
}

/// 把当前数据库逻辑导出到 `out_dir`，返回 manifest。
///
/// `should_cancel` 在每张表开始及每 500 行检查一次；取消返回 `DumpError::Cancelled`。
pub async fn logical_dump<F, C>(
    pool: &AnyPool,
    out_dir: &Path,
    dialect: Dialect,
    mut on_progress: F,
    should_cancel: C,
) -> Result<Manifest, DumpError>
where
    F: FnMut(usize, usize),
    C: Fn() -> bool,
{
    if dialect == Dialect::Sqlite {
        return Err(DumpError::Failed(
            "SQLite 不走逻辑导出，请使用文件快照".to_string(),
        ));
    }
    tokio::fs::create_dir_all(out_dir).await?;
    let mysql = dialect == Dialect::MySql;
    let dialect_str = db::dialect_name(dialect);
    let created_str = crate::time::now_cn()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let preamble = session_preamble(dialect);

    let data_path = out_dir.join("data.sql");
    let schema_path = out_dir.join("schema.sql");
    let manifest_path = out_dir.join("manifest.json");

    let tables = dump_table_names(pool).await?;
    let total_tables = tables.len();
    let mut per_table: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_rows = 0usize;

    let file = tokio::fs::File::create(&data_path).await?;
    let mut out = BufWriter::new(file);
    let header = format!(
        "-- {APP_NAME} logical backup\n-- dialect: {dialect_str}\n-- created: {created_str}\n-- 恢复：先执行 schema.sql 建表，再执行本文件导入数据。\n\n"
    );
    out.write_all(header.as_bytes()).await?;
    out.write_all(preamble.as_bytes()).await?;
    on_progress(0, total_tables);

    for table in &tables {
        if should_cancel() {
            let _ = out.flush().await;
            return Err(DumpError::Cancelled);
        }
        let qtable = db::quote_ident_for(dialect, table);
        let select_sql = format!("SELECT * FROM {qtable}");
        let mut stream = sqlx::query(&select_sql).fetch(pool);
        let mut n = 0usize;
        let mut buf: Vec<String> = Vec::with_capacity(FLUSH_ROWS);
        let mut prefix: Option<String> = None;
        while let Some(row) = stream.next().await {
            let row = row?;
            if n % CANCEL_CHECK_EVERY == 0 && should_cancel() {
                let _ = out.flush().await;
                return Err(DumpError::Cancelled);
            }
            let prefix_str = match &prefix {
                Some(p) => p,
                None => {
                    let (cols, vals) = db::row_columns_values(&row);
                    let col_sql = cols
                        .iter()
                        .map(|c| db::quote_ident_for(dialect, c))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let p = format!("INSERT INTO {qtable}({col_sql}) VALUES(");
                    let lits = vals
                        .iter()
                        .map(|v| sql_literal(v, mysql))
                        .collect::<Vec<_>>()
                        .join(", ");
                    buf.push(format!("{p}{lits});\n"));
                    prefix = Some(p.clone());
                    n += 1;
                    if buf.len() >= FLUSH_ROWS {
                        for line in buf.drain(..) {
                            out.write_all(line.as_bytes()).await?;
                        }
                    }
                    continue;
                }
            };
            let (_, vals) = db::row_columns_values(&row);
            let lits = vals
                .iter()
                .map(|v| sql_literal(v, mysql))
                .collect::<Vec<_>>()
                .join(", ");
            buf.push(format!("{prefix_str}{lits});\n"));
            n += 1;
            if buf.len() >= FLUSH_ROWS {
                for line in buf.drain(..) {
                    out.write_all(line.as_bytes()).await?;
                }
            }
        }
        if !buf.is_empty() {
            for line in buf.drain(..) {
                out.write_all(line.as_bytes()).await?;
            }
        }
        per_table.insert(table.clone(), n);
        total_rows += n;
        on_progress(per_table.len(), total_tables);
    }

    if dialect == Dialect::Postgres {
        let resets = pg_sequence_reset_sql(pool, &tables).await?;
        if !resets.is_empty() {
            out.write_all("\n-- 重置自增序列（恢复后新插入不会撞主键）\n".as_bytes())
                .await?;
            let body = format!("{}\n", resets.join("\n"));
            out.write_all(body.as_bytes()).await?;
        }
    }
    out.flush().await?;
    drop(out);

    let schema_body = db::schema_ddl(dialect);
    let schema_text = format!(
        "-- {APP_NAME} schema\n-- dialect: {dialect_str}\n-- created: {created_str}\n\n{preamble}{schema_body}"
    );
    tokio::fs::write(&schema_path, schema_text).await?;

    let manifest = Manifest {
        app: APP_NAME.to_string(),
        format: FORMAT_VERSION.to_string(),
        dialect: dialect_str.to_string(),
        tables: total_tables,
        rows: total_rows,
        created_at: created_str,
        table_rows: per_table,
        files: vec![
            data_path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            schema_path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            manifest_path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
        ],
    };
    let mut manifest_text =
        serde_json::to_string_pretty(&manifest).map_err(|e| DumpError::Failed(e.to_string()))?;
    manifest_text.push('\n');
    tokio::fs::write(&manifest_path, manifest_text).await?;
    Ok(manifest)
}

/// 测试辅助：同步写文件的简版（不参与生产路径）。
#[allow(dead_code)]
pub fn write_text_for_test(path: &Path, text: &str) -> std::io::Result<()> {
    let mut f = std::fs::File::create(path)?;
    f.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_string_mysql_and_pg() {
        assert_eq!(quote_string("O'Reilly", false), "'O''Reilly'");
        assert_eq!(quote_string(r"a\b", false), r"'a\b'");
        assert_eq!(quote_string(r"a\b", true), r"'a\\b'");
        assert_eq!(quote_string("a\0b", true), r"'a\0b'");
        assert_eq!(quote_string("a'\\\0b", true), r"'a''\\\0b'");
    }

    #[test]
    fn sql_literals() {
        assert_eq!(sql_literal(&DbVal::Null, false), "NULL");
        assert_eq!(sql_literal(&DbVal::Int(42), false), "42");
        assert_eq!(sql_literal(&DbVal::Real(1.0), false), "1.0");
        assert_eq!(sql_literal(&DbVal::Real(0.1), false), "0.1");
        assert_eq!(sql_literal(&DbVal::Real(f64::NAN), false), "NULL");
        assert_eq!(sql_literal(&DbVal::Real(f64::INFINITY), false), "NULL");
        assert_eq!(sql_literal(&DbVal::Real(1e20), false), "1e+20");
        assert_eq!(sql_literal(&DbVal::Real(1e-5), false), "1e-05");
        assert_eq!(sql_literal(&DbVal::Text("x'y".to_string()), true), "'x''y'");
    }

    #[test]
    fn manifest_serialization_order_and_format() {
        let mut table_rows = BTreeMap::new();
        table_rows.insert("a".to_string(), 2usize);
        table_rows.insert("b".to_string(), 0);
        let m = Manifest {
            app: "fight-for-stock".into(),
            format: "logical-dump-v1".into(),
            dialect: "mysql".into(),
            tables: 2,
            rows: 2,
            created_at: "2026-01-02 03:04:05".into(),
            table_rows,
            files: vec![
                "data.sql".into(),
                "schema.sql".into(),
                "manifest.json".into(),
            ],
        };
        let text = serde_json::to_string_pretty(&m).unwrap() + "\n";
        let expected = "{\n  \"app\": \"fight-for-stock\",\n  \"format\": \"logical-dump-v1\",\n  \"dialect\": \"mysql\",\n  \"tables\": 2,\n  \"rows\": 2,\n  \"created_at\": \"2026-01-02 03:04:05\",\n  \"table_rows\": {\n    \"a\": 2,\n    \"b\": 0\n  },\n  \"files\": [\n    \"data.sql\",\n    \"schema.sql\",\n    \"manifest.json\"\n  ]\n}\n";
        assert_eq!(text, expected);
    }
}
