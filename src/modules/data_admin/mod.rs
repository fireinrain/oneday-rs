//! 数据管理：池查询、数据状态、数据库备份（对齐 `app/routers/data.py` 的已迁移部分）。
//!
//! 抓取任务、日更控制与按年回补依赖尚未迁移的 `fetcher/backfill`，后续补充。
pub mod backfill;
pub mod backup;
pub mod bj_purge;
pub mod fetcher;
pub mod health;
pub mod price_migrate;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderValue};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::db::{self, DbVal, Dialect};
use crate::error::{AppError, AppResult};
use crate::extract::ApiJson;
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;
use crate::store;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/data/today", post(fetch_today))
        .route("/api/data/fetch", post(fetch_start))
        .route("/api/data/fetch/job/{job_id}", get(fetch_job))
        .route(
            "/api/data/fetch/job/{job_id}/cancel",
            post(fetch_job_cancel),
        )
        .route("/api/data/kline/backfill", post(kline_backfill))
        .route("/api/data/health", get(health_report))
        .route("/api/data/pool", get(pool))
        .merge(backfill::router())
        .route("/api/data/status", get(status))
        .route("/api/data/backup", post(backup_start))
        .route("/api/data/backup/{task_id}", get(backup_status))
        .route("/api/data/backup/{task_id}/cancel", post(backup_cancel))
        .route("/api/data/backup/{task_id}/download", get(backup_download))
        .route("/api/data/bj-purge", post(bj_purge_start))
        .route("/api/data/bj-purge/{task_id}", get(bj_purge_status))
}

// ---------------------------------------------------------------- 池 / 状态
async fn health_report(State(state): State<AppState>) -> AppResult<Json<Value>> {
    Ok(success(health::data_health(&state).await))
}

#[derive(Debug, serde::Deserialize)]
struct PoolQuery {
    #[serde(default = "limit_up_default")]
    kind: String,
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
}
fn limit_up_default() -> String {
    "limit_up".into()
}

async fn pool(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<PoolQuery>,
) -> AppResult<Response> {
    if !["limit_up", "break", "limit_down"].contains(&q.kind.as_str()) {
        return Err(AppError::bad_request(
            "kind must be limit_up|break|limit_down",
        ));
    }
    let (start, end) = if q.start.is_empty() {
        let dates = store::trading_dates(&state.db).await?;
        let last = dates.last().cloned().unwrap_or_default();
        (last.clone(), last)
    } else if q.end.is_empty() {
        (q.start.clone(), q.start.clone())
    } else {
        (q.start.clone(), q.end.clone())
    };
    let table = store::pool_table(&q.kind);
    let cond = crate::codes::non_bj_sql_condition("code");
    let sig_row = db::fetch_one(
        &state.db,
        &format!(
            "SELECT COUNT(*) AS n, COALESCE(MAX(date), '') AS d, \
             COALESCE(SUM(amount), 0) AS a FROM {table} \
             WHERE date BETWEEN ? AND ? AND {cond}"
        ),
        &[DbVal::text(&start), DbVal::text(&end)],
    )
    .await
    .unwrap_or(None);
    let sig = |k: &str| -> String {
        sig_row
            .as_ref()
            .and_then(|r| r.get(k))
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    };
    let key = format!(
        "api:data/pool:{}:{start}:{end}:{}:{}:{}",
        q.kind,
        sig("n"),
        sig("d"),
        sig("a")
    );
    let etag = format!(
        "\"{}\"",
        &format!("{:x}", md5::compute(key.as_bytes()))[..16]
    );
    let not_modified = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').any(|p| p.trim() == etag || p.trim() == "*"))
        .unwrap_or(false);
    if not_modified {
        return Ok(Response::builder()
            .status(304)
            .header(header::ETAG, etag)
            .header(header::CACHE_CONTROL, "private, max-age=30")
            .body(Body::empty())
            .unwrap_or_else(|_| Response::new(Body::empty())));
    }
    let kind = q.kind.clone();
    let bytes = state
        .cache
        .local_bytes(&key, 30, || async {
            let rows = store::get_pool(&state.db, &kind, &start, &end).await?;
            let v = json!({"code": 0, "message": "ok", "data": {"kind": kind, "rows": rows}});
            let raw = serde_json::to_vec(&v).map_err(|e| AppError::Other(e.to_string()))?;
            Ok(bytes::Bytes::from(raw))
        })
        .await?;
    Ok(Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, "private, max-age=30")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::empty())))
}

fn count_cache() -> &'static Mutex<Option<(Instant, i64, i64)>> {
    static C: OnceLock<Mutex<Option<(Instant, i64, i64)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// 日线写入/删除/迁移后立即失效 30 秒计数缓存（对齐 `db.invalidate_kline_stats`）。
pub(crate) fn invalidate_kline_cache() {
    let mut g = count_cache().lock().unwrap_or_else(|e| e.into_inner());
    *g = None;
}

pub(crate) async fn kline_counts(state: &AppState) -> AppResult<(i64, i64)> {
    {
        let g = count_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ts, d, c)) = *g {
            if ts.elapsed().as_secs() < 30 {
                return Ok((d, c));
            }
        }
    }
    // 与源 db.kline_stats 语义一致：覆盖的交易日数 / 股票数（30s 进程缓存）。
    let dates = crate::db::count(
        &state.db,
        "SELECT COUNT(DISTINCT date) FROM daily_kline",
        &[],
    )
    .await?;
    let cond = crate::codes::non_bj_sql_condition("code");
    let codes = crate::db::count(
        &state.db,
        &format!("SELECT COUNT(DISTINCT code) FROM daily_kline WHERE {cond}"),
        &[],
    )
    .await?;
    let mut g = count_cache().lock().unwrap_or_else(|e| e.into_inner());
    *g = Some((Instant::now(), dates, codes));
    Ok((dates, codes))
}

async fn status(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let pool_dates = store::trading_dates(&state.db).await?;
    let kline_dates = store::get_kline_dates(&state.db, Some(30))
        .await
        .unwrap_or_default();
    let (kline_count, kline_codes) = kline_counts(&state).await?;
    let db_size = database_size(&state).await;
    Ok(success(json!({
        "pool_dates": pool_dates,
        "kline_dates": kline_dates,
        "kline_count": kline_count,
        "kline_codes": kline_codes,
        "db_size": db_size,
        "price_migration": price_migrate::status(),
    })))
}

/// SQLite URL 的 database 部分（对齐 SQLAlchemy `make_url(url).database`）。
fn sqlite_url_database(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("sqlite:") {
        return None;
    }
    let rest = &url["sqlite:".len()..];
    let rest = rest.split('?').next().unwrap_or(rest);
    let path = if let Some(r) = rest.strip_prefix("///") {
        r
    } else if let Some(r) = rest.strip_prefix("//") {
        r
    } else {
        rest
    };
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

async fn database_size(state: &AppState) -> Value {
    let d = db::dialect();
    match d {
        Dialect::Sqlite => {
            let db_name = sqlite_url_database(&state.config.database_url).unwrap_or_default();
            let (bytes, file) = if db_name.is_empty() || db_name == ":memory:" {
                (0u64, "内存库".to_string())
            } else {
                let path = db::sqlite_path_from_url(&state.config.database_url, &state.config)
                    .unwrap_or_else(|_| state.config.db_path.clone());
                let mut total = 0u64;
                for suffix in ["", "-wal", "-shm"] {
                    let p = format!("{}{}", path.display(), suffix);
                    if let Ok(m) = std::fs::metadata(&p) {
                        total += m.len();
                    }
                }
                let file = path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                (total, file)
            };
            json!({
                "dialect": "sqlite",
                "source": "exact",
                "bytes": bytes,
                "file": file,
            })
        }
        Dialect::MySql | Dialect::Postgres => {
            let dialect = db::dialect_name(d);
            let sql = if d == Dialect::MySql {
                "SELECT COALESCE(SUM(data_length + index_length), 0) \
                 FROM information_schema.TABLES WHERE table_schema = DATABASE()"
            } else {
                "SELECT pg_database_size(current_database())"
            };
            match db::fetch_scalar_i64(&state.db, sql, &[]).await {
                Ok(bytes) => json!({
                    "dialect": dialect,
                    "source": "exact",
                    "bytes": bytes,
                }),
                Err(e) => json!({
                    "dialect": dialect,
                    "source": "unavailable",
                    "bytes": Value::Null,
                    "error": e.message().chars().take(120).collect::<String>(),
                }),
            }
        }
    }
}

// ---------------------------------------------------------------- 备份任务
const BACKUP_DIR: &str = "/tmp/ffs-db-backup";
const BACKUP_KEEP_MIN: i64 = 60;

#[derive(Clone, Default)]
struct BackupState {
    task_id: String,
    status: String,
    progress: i64,
    finished: bool,
    cancelled: bool,
    error: Option<String>,
    created: Option<chrono::NaiveDateTime>,
    zip_path: Option<String>,
    zip_size: Option<u64>,
    raw_size: Option<u64>,
    stamp: Option<String>,
    tmpdir: Option<String>,
    dialect: String,
    backup_type: String,
}

fn backup_cell() -> &'static Mutex<Option<BackupState>> {
    static B: OnceLock<Mutex<Option<BackupState>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(None))
}

fn read_backup() -> Option<BackupState> {
    backup_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn update_backup(f: impl FnOnce(&mut BackupState)) {
    let mut g = backup_cell().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = g.as_mut() {
        f(st);
    }
}

fn is_cancelled() -> bool {
    read_backup().map(|s| s.cancelled).unwrap_or(false)
}

/// 启动时清空备份目录（残留产物已无任务可下载）。
pub fn purge_backup_dir() {
    let _ = std::fs::remove_dir_all(BACKUP_DIR);
    let _ = std::fs::create_dir_all(BACKUP_DIR);
}

fn clear_backup(task_id: &str) {
    let mut g = backup_cell().lock().unwrap_or_else(|e| e.into_inner());
    let same = g.as_ref().map(|s| s.task_id == task_id).unwrap_or(false);
    if same {
        if let Some(st) = g.take() {
            if let Some(dir) = st.tmpdir {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
}

fn expired(st: &BackupState) -> bool {
    st.created
        .map(|c| (crate::time::now_cn().naive_local() - c).num_minutes() > BACKUP_KEEP_MIN)
        .unwrap_or(false)
}

async fn backup_start(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    if !user.0.is_super_admin() {
        return Err(AppError::forbidden("权限不足"));
    }
    let d = db::dialect();
    let dialect = db::dialect_name(d).to_string();
    let src: Option<PathBuf> = if d == Dialect::Sqlite {
        let Some(db_name) = sqlite_url_database(&state.config.database_url) else {
            return Err(AppError::bad_request(
                "当前数据库不是 SQLite，无法导出文件备份",
            ));
        };
        let path = if db_name == ":memory:" {
            PathBuf::from(":memory:")
        } else {
            db::sqlite_path_from_url(&state.config.database_url, &state.config)?
        };
        if !path.exists() {
            return Err(AppError::not_found("数据库文件不存在"));
        }
        Some(path)
    } else {
        None
    };
    let backup_type = if d == Dialect::Sqlite {
        "snapshot"
    } else {
        "logical"
    };
    let old = {
        let mut g = backup_cell().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = g.as_ref() {
            if !st.finished {
                return Ok(success(json!({
                    "task_id": st.task_id, "status": "running",
                    "message": "已有备份任务在跑，请等待或使用同一个 task_id 轮询",
                })));
            }
        }
        let task_id = format!("b{}", crate::time::now_cn().format("%Y%m%d%H%M%S"));
        g.replace(BackupState {
            task_id: task_id.clone(),
            status: "running".into(),
            dialect: dialect.clone(),
            backup_type: backup_type.to_string(),
            created: Some(crate::time::now_cn().naive_local()),
            ..Default::default()
        })
    };
    // 上一轮已结束任务的产物在新任务开始前清理（对齐源 `_clear_backup_state(old)`）。
    if let Some(old) = old {
        if let Some(dir) = old.tmpdir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    let task_id = read_backup().map(|s| s.task_id).unwrap_or_default();
    let db = state.db.clone();
    let tid = task_id.clone();
    tokio::spawn(async move { backup_worker(db, d, src, tid).await });
    Ok(success(json!({
        "task_id": task_id,
        "status": "running",
        "dialect": dialect,
        "backup_type": backup_type,
    })))
}

async fn backup_worker(db: sqlx::AnyPool, dialect: Dialect, src: Option<PathBuf>, task_id: String) {
    let dir = Path::new(BACKUP_DIR).join(&task_id);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        update_backup(|st| {
            st.finished = true;
            st.status = "failed".into();
            st.progress = 0;
            st.error = Some(format!("{e}").chars().take(200).collect());
        });
        return;
    }
    update_backup(|st| st.tmpdir = Some(dir.to_string_lossy().to_string()));

    if dialect == Dialect::Sqlite {
        let Some(src) = src else {
            fail_backup(&dir, "缺少 SQLite 数据库文件路径");
            return;
        };
        let snapshot = dir.join("stock.db");
        // 快照：VACUUM INTO 生成一致性副本（等价 sqlite backup API）；失败则连 -wal/-shm 一起拷。
        let sql = format!(
            "VACUUM INTO '{}'",
            snapshot.to_string_lossy().replace('\'', "''")
        );
        let vacuum_ok = sqlx::query(&sql).execute(&db).await.is_ok();
        if !vacuum_ok {
            for suffix in ["", "-wal", "-shm"] {
                let p = PathBuf::from(format!("{}{suffix}", src.to_string_lossy()));
                if p.exists() {
                    let _ = std::fs::copy(&p, dir.join(p.file_name().unwrap_or_default()));
                }
            }
        }
    } else {
        let dump_res = backup::logical_dump(
            &db,
            &dir,
            dialect,
            |done, total| {
                if !is_cancelled() {
                    let p = 10 + ((done as f64) / ((total + 1) as f64) * 20.0) as i64;
                    update_backup(|st| st.progress = p);
                }
            },
            is_cancelled,
        )
        .await;
        match dump_res {
            Ok(_) => {}
            Err(backup::DumpError::Cancelled) => {
                let _ = std::fs::remove_dir_all(&dir);
                update_backup(|st| {
                    st.finished = true;
                    st.status = "failed".into();
                    st.error = Some("已取消".into());
                    st.progress = 0;
                });
                return;
            }
            Err(backup::DumpError::Failed(e)) => {
                fail_backup(&dir, &e);
                return;
            }
        }
    }
    if is_cancelled() {
        // 与源一致：取消后立刻删掉产物，不在 /tmp 留大文件
        let _ = std::fs::remove_dir_all(&dir);
        update_backup(|st| {
            st.finished = true;
            st.status = "failed".into();
            st.error = Some("已取消".into());
            st.progress = 0;
        });
        return;
    }
    update_backup(|st| st.progress = 40);

    let stamp = crate::time::now_cn().format("%Y%m%d_%H%M").to_string();
    let zip_path = dir.join(format!("stock_backup_{stamp}.zip"));
    let files: Vec<PathBuf> = {
        let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file() && p.extension().map(|x| x != "zip").unwrap_or(true))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    };
    let raw_size: u64 = files
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    let zip_res = tokio::task::spawn_blocking({
        let zip_path = zip_path.clone();
        let files = files.clone();
        move || -> Result<(), String> {
            use std::io::{Read, Write};
            let f = std::fs::File::create(&zip_path).map_err(|e| e.to_string())?;
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(1));
            let total = raw_size.max(1) as f64;
            let mut moved = 0u64;
            for p in &files {
                let name = p
                    .file_name()
                    .map(|x| x.to_string_lossy().to_string())
                    .unwrap_or_default();
                zw.start_file(name, opts).map_err(|e| e.to_string())?;
                let mut fsrc = std::fs::File::open(p).map_err(|e| e.to_string())?;
                let mut buf = vec![0u8; 1 << 20];
                loop {
                    if is_cancelled() {
                        return Err("cancelled".into());
                    }
                    let n = fsrc.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    zw.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                    moved += n as u64;
                    update_backup(|st| st.progress = 40 + (moved as f64 / total * 55.0) as i64);
                }
            }
            zw.finish().map_err(|e| e.to_string())?;
            Ok(())
        }
    })
    .await;

    match zip_res {
        Ok(Ok(())) => {
            for p in &files {
                let _ = std::fs::remove_file(p);
            }
            let zip_size = std::fs::metadata(&zip_path).map(|m| m.len()).ok();
            update_backup(|st| {
                st.finished = true;
                st.status = "done".into();
                st.progress = 100;
                st.zip_path = Some(zip_path.to_string_lossy().to_string());
                st.zip_size = zip_size;
                st.raw_size = Some(raw_size);
                st.stamp = Some(stamp);
            });
        }
        Ok(Err(e)) => {
            let cancelled = e == "cancelled";
            let _ = std::fs::remove_dir_all(&dir);
            update_backup(|st| {
                st.finished = true;
                st.status = "failed".into();
                st.progress = 0;
                st.error = Some(if cancelled {
                    "已取消".to_string()
                } else {
                    e.chars().take(200).collect()
                });
            });
        }
        Err(e) => {
            fail_backup(&dir, &format!("{e}"));
        }
    }
}

fn fail_backup(dir: &Path, err: &str) {
    let _ = std::fs::remove_dir_all(dir);
    update_backup(|st| {
        st.finished = true;
        st.status = "failed".into();
        st.progress = 0;
        st.error = Some(err.chars().take(200).collect());
    });
}

fn public_state(st: &BackupState) -> Value {
    json!({
        "task_id": st.task_id,
        "status": if st.status.is_empty() { "running" } else { &st.status },
        "progress": st.progress,
        "finished": st.finished,
        "cancelled": st.cancelled,
        "error": st.error,
        "zip_size": st.zip_size,
        "raw_size": st.raw_size,
        "stamp": st.stamp,
        "dialect": if st.dialect.is_empty() { "sqlite" } else { st.dialect.as_str() },
        "backup_type": if st.backup_type.is_empty() { "snapshot" } else { st.backup_type.as_str() },
    })
}

async fn backup_status(
    State(_state): State<AppState>,
    user: AuthUser,
    crate::extract::ApiPath(task_id): crate::extract::ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    if !user.0.is_super_admin() {
        return Err(AppError::forbidden("权限不足"));
    }
    let Some(st) = read_backup() else {
        return Err(AppError::not_found("task not found"));
    };
    if st.task_id != task_id {
        return Err(AppError::not_found("task not found"));
    }
    if st.finished && expired(&st) {
        clear_backup(&st.task_id);
        return Err(AppError::not_found("task expired"));
    }
    Ok(success(public_state(&st)))
}

async fn backup_cancel(
    State(_state): State<AppState>,
    user: AuthUser,
    crate::extract::ApiPath(task_id): crate::extract::ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    if !user.0.is_super_admin() {
        return Err(AppError::forbidden("权限不足"));
    }
    let Some(st) = read_backup() else {
        return Err(AppError::not_found("task not found"));
    };
    if st.task_id != task_id {
        return Err(AppError::not_found("task not found"));
    }
    if st.finished {
        return Ok(success(
            json!({"ok": true, "finished": true, "status": st.status}),
        ));
    }
    update_backup(|s| s.cancelled = true);
    Ok(success(json!({"ok": true, "finished": false})))
}

/// 流结束后删除备份文件并清空任务态（等价源的 BackgroundTask）。
struct DeleteOnDrop {
    path: PathBuf,
    task_id: String,
}
impl Drop for DeleteOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        clear_backup(&self.task_id);
    }
}

async fn backup_download(
    State(_state): State<AppState>,
    user: AuthUser,
    crate::extract::ApiPath(task_id): crate::extract::ApiPath<String>,
) -> AppResult<Response> {
    user.require_perm("data:read")?;
    if !user.0.is_super_admin() {
        return Err(AppError::forbidden("权限不足"));
    }
    let Some(st) = read_backup() else {
        return Err(AppError::not_found("task not found or not finished"));
    };
    let Some(zip_path) = st
        .zip_path
        .clone()
        .filter(|_| st.task_id == task_id && st.finished)
    else {
        return Err(AppError::not_found("task not found or not finished"));
    };
    if expired(&st) {
        clear_backup(&st.task_id);
        return Err(AppError::not_found("task expired"));
    }
    let path = PathBuf::from(&zip_path);
    if !path.exists() {
        return Err(AppError::internal("backup file missing"));
    }
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|e| AppError::internal(format!("backup file missing: {e}")))?;
    let guard = DeleteOnDrop {
        path,
        task_id: st.task_id.clone(),
    };
    let stream = futures::stream::unfold(
        Some((file, vec![0u8; 1 << 20], guard)),
        |state| async move {
            use tokio::io::AsyncReadExt;
            let (mut file, mut buf, guard) = state?;
            match file.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => Some((
                    Ok::<_, std::io::Error>(bytes::Bytes::copy_from_slice(&buf[..n])),
                    Some((file, buf, guard)),
                )),
                Err(e) => Some((Err(e), None)),
            }
        },
    );
    let stamp = st.stamp.clone().unwrap_or_default();
    let disp = HeaderValue::from_str(&format!("attachment; filename=stock_backup_{stamp}.zip"))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"));
    let mut resp = Response::new(Body::from_stream(stream));
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(header::CONTENT_DISPOSITION, disp);
    Ok(resp)
}

// ---------------------------------------------------------------- 抓取任务
#[derive(Clone, Default)]
struct Job {
    job_id: String,
    start: String,
    end: String,
    requested: i64,
    total: i64,
    done: i64,
    fetched: i64,
    cached: i64,
    failed_count: i64,
    failed: Vec<Value>,
    detail: Vec<Value>,
    current: String,
    finished: bool,
    cancelled: bool,
    created: Option<chrono::NaiveDateTime>,
}

fn jobs() -> &'static Mutex<HashMap<String, Job>> {
    static J: OnceLock<Mutex<HashMap<String, Job>>> = OnceLock::new();
    J.get_or_init(|| Mutex::new(HashMap::new()))
}
fn job_seq() -> &'static AtomicI64 {
    static S: AtomicI64 = AtomicI64::new(0);
    &S
}
fn next_job_id() -> String {
    format!("f{}", job_seq().fetch_add(1, Ordering::SeqCst) + 1)
}
fn update_job(id: &str, f: impl FnOnce(&mut Job)) {
    let mut g = jobs().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(j) = g.get_mut(id) {
        f(j);
    }
}
fn job_cancelled(id: &str) -> bool {
    jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .map(|j| j.cancelled)
        .unwrap_or(false)
}

fn prune_jobs() {
    let mut g = jobs().lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::time::now_cn().naive_local();
    g.retain(|_, v| {
        !(v.finished
            && v.created
                .map(|c| (now - c).num_minutes() > BACKUP_KEEP_MIN)
                .unwrap_or(false))
    });
    if g.len() > 20 {
        let mut finished: Vec<(String, Option<chrono::NaiveDateTime>)> = g
            .iter()
            .filter(|(_, v)| v.finished)
            .map(|(k, v)| (k.clone(), v.created))
            .collect();
        finished.sort_by_key(|x| std::cmp::Reverse(x.1));
        for (k, _) in finished.into_iter().skip(20) {
            g.remove(&k);
        }
    }
}

fn weekdays_between(start: &str, end: &str) -> Vec<String> {
    use chrono::Datelike;
    let (Ok(s), Ok(mut e)) = (
        chrono::NaiveDate::parse_from_str(start, "%Y%m%d"),
        chrono::NaiveDate::parse_from_str(end, "%Y%m%d"),
    ) else {
        return Vec::new();
    };
    let today = crate::time::now_cn().date_naive();
    if e > today {
        e = today;
    }
    let mut out = Vec::new();
    let mut cur = s;
    while cur <= e {
        if cur.weekday().num_days_from_monday() < 5 {
            out.push(cur.format("%Y%m%d").to_string());
        }
        cur += chrono::Duration::days(1);
    }
    out
}

fn next_trading_day(state: &AppState, d: &str) -> String {
    // 同步版：优先 trade_calendar，缺失时退化为工作日 +1。
    let found = std::thread::scope(|scope| {
        let db = &state.db;
        scope
            .spawn(move || {
                let rt = tokio::runtime::Handle::try_current();
                let _ = rt;
                db.clone()
            })
            .join()
            .ok()
    });
    let _ = found;
    let mut dt = chrono::NaiveDate::parse_from_str(d, "%Y%m%d")
        .unwrap_or_else(|_| crate::time::now_cn().date_naive())
        + chrono::Duration::days(1);
    use chrono::Datelike;
    while dt.weekday().num_days_from_monday() >= 5 {
        dt += chrono::Duration::days(1);
    }
    dt.format("%Y%m%d").to_string()
}

async fn next_trading_day_async(state: &AppState, d: &str) -> String {
    let found = crate::db::fetch_scalar_str(
        &state.db,
        "SELECT MIN(cal_date) FROM trade_calendar WHERE cal_date > ? AND is_open = 1",
        &[DbVal::text(d)],
    )
    .await
    .ok()
    .flatten();
    match found {
        Some(x) if !x.is_empty() => x,
        _ => next_trading_day(state, d),
    }
}

#[derive(Debug, serde::Deserialize)]
struct FetchRequest {
    start: String,
    end: String,
    #[serde(default)]
    #[allow(dead_code)]
    codes: Option<Vec<String>>,
}

async fn fetch_today(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    use chrono::{Datelike, Timelike};
    user.require_perm("data:read")?;
    user.require_perm("data:write")?;
    let bj = crate::time::now_cn();
    let d = bj.format("%Y%m%d").to_string();
    if bj.weekday().num_days_from_monday() >= 5 {
        return Ok(success(
            json!({"date": d, "status": "weekend", "fetched": false}),
        ));
    }
    if (bj.hour(), bj.minute()) < (15, 20) {
        return Ok(success(
            json!({"date": d, "status": "market_open", "fetched": false}),
        ));
    }
    if crate::store::pool_exists(&state.db, "limit_up", &d).await? {
        if !crate::store::snapshot_exists(&state.db, &d).await? {
            // 源在快照失败时忽略异常，不影响缓存命中返回。
            let _ = fetcher::ensure_snapshot(&state, &d).await;
        }
        return Ok(success(
            json!({"date": d, "status": "cached", "fetched": false}),
        ));
    }
    match fetcher::ensure_pool_date(&state, &d).await {
        Ok(r) => {
            if r.get("trading_day").and_then(Value::as_bool) == Some(false) {
                return Ok(success(
                    json!({"date": d, "status": "not_trading_day", "fetched": true}),
                ));
            }
            if !crate::store::snapshot_exists(&state.db, &d).await? {
                let _ = fetcher::ensure_snapshot(&state, &d).await;
            }
            let mut out = json!({"date": d, "status": "ok", "fetched": true});
            if let (Value::Object(m), Value::Object(r2)) = (&mut out, r) {
                for (k, v) in r2 {
                    m.insert(k, v);
                }
            }
            Ok(success(out))
        }
        Err(e) => Ok(success(
            json!({"date": d, "status": "failed", "fetched": false, "error": e.message()}),
        )),
    }
}

async fn fetch_start(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(req): ApiJson<FetchRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    user.require_perm("data:write")?;
    // 对齐源：datetime.strptime(start/end, "%Y%m%d") 失败时未捕获 ValueError → 500
    if crate::time::parse_ymd(&req.start).is_none() || crate::time::parse_ymd(&req.end).is_none() {
        return Err(AppError::Other("日期格式非法".into()));
    }
    let days = weekdays_between(&req.start, &req.end);
    if days.is_empty() {
        return Ok(success(
            json!({"job_id": null, "requested": 0, "finished": true}),
        ));
    }
    let requested = days.len() as i64;
    let job_id = next_job_id();
    let job = Job {
        job_id: job_id.clone(),
        start: req.start.clone(),
        end: req.end.clone(),
        requested,
        created: Some(crate::time::now_cn().naive_local()),
        ..Default::default()
    };
    jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(job_id.clone(), job);
    let st = state.clone();
    let jid = job_id.clone();
    tokio::spawn(async move { fetch_worker(st, jid, days).await });
    prune_jobs();
    Ok(success(
        json!({"job_id": job_id, "requested": requested, "started": true}),
    ))
}

async fn fetch_worker(state: AppState, job_id: String, days: Vec<String>) {
    for (idx, d) in days.iter().enumerate() {
        if job_cancelled(&job_id) {
            break;
        }
        update_job(&job_id, |j| j.current = d.clone());
        let exists = crate::store::pool_exists(&state.db, "limit_up", d)
            .await
            .unwrap_or(false);
        if exists {
            update_job(&job_id, |j| j.cached += 1);
        } else {
            match fetcher::ensure_pool_date(&state, d).await {
                Ok(r) => {
                    update_job(&job_id, |j| {
                        j.fetched += 1;
                        j.detail.push(json!({"date": d, "result": r}));
                    });
                }
                Err(e) => {
                    update_job(&job_id, |j| {
                        j.failed_count += 1;
                        j.failed.push(json!({"date": d, "error": e.message().chars().take(120).collect::<String>()}));
                    });
                }
            }
        }
        update_job(&job_id, |j| j.done = idx as i64 + 1);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await; // 频率限制保护
    }
    update_job(&job_id, |j| {
        j.current = String::new();
        j.finished = true;
    });
}

async fn fetch_job(
    State(_state): State<AppState>,
    crate::extract::ApiPath(job_id): crate::extract::ApiPath<String>,
) -> AppResult<Json<Value>> {
    let g = jobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = g.get(&job_id) else {
        return Err(AppError::not_found("job not found"));
    };
    let failed_tail: Vec<Value> = st.failed.iter().rev().take(20).rev().cloned().collect();
    Ok(success(json!({
        "job_id": st.job_id,
        "start": st.start,
        "end": st.end,
        // 对齐源 `st.get("requested", st.get("total", 0))`：补K任务只有 total
        "requested": if st.requested != 0 { st.requested } else { st.total },
        "done": st.done,
        "fetched": st.fetched,
        "cached": st.cached,
        "failed_count": st.failed_count,
        "failed": failed_tail,
        "current": st.current,
        "finished": st.finished,
        "cancelled": st.cancelled,
    })))
}

async fn fetch_job_cancel(
    State(_state): State<AppState>,
    user: AuthUser,
    crate::extract::ApiPath(job_id): crate::extract::ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    user.require_perm("data:write")?;
    let mut g = jobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = g.get_mut(&job_id) else {
        return Err(AppError::not_found("job not found"));
    };
    st.cancelled = true;
    Ok(success(json!({"ok": true})))
}

async fn max_kline_dates(state: &AppState) -> HashMap<String, String> {
    let cond = crate::codes::non_bj_sql_condition("code");
    crate::db::fetch_all(
        &state.db,
        &format!("SELECT code, MAX(date) AS max_date FROM daily_kline WHERE {cond} GROUP BY code"),
        &[],
    )
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| {
        let c = r.get("code").and_then(Value::as_str)?.to_string();
        let d = r
            .get("max_date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Some((c, d))
    })
    .collect()
}

async fn kline_backfill(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(req): ApiJson<FetchRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    user.require_perm("data:write")?;
    let stock_list = crate::store::get_stock_list(&state.db).await?;
    if stock_list.is_empty() {
        return Ok(success(
            json!({"job_id": null, "total": 0, "message": "股票仓库为空，请先抓取股票列表"}),
        ));
    }
    let job_id = next_job_id();
    let job = Job {
        job_id: job_id.clone(),
        start: req.start.clone(),
        end: req.end.clone(),
        created: Some(crate::time::now_cn().naive_local()),
        ..Default::default()
    };
    jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(job_id.clone(), job);
    let st = state.clone();
    let jid = job_id.clone();
    let (start, end) = (req.start.clone(), req.end.clone());
    tokio::spawn(async move { kline_worker(st, jid, start, end).await });
    prune_jobs();
    Ok(success(
        json!({"job_id": job_id, "total": stock_list.len(), "started": true}),
    ))
}

async fn kline_worker(state: AppState, job_id: String, start: String, end: String) {
    let mut codes: Vec<String> = crate::store::get_stock_list(&state.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    codes.sort();
    codes.dedup();
    update_job(&job_id, |j| j.total = codes.len() as i64);
    let max_dates = max_kline_dates(&state).await;
    for (idx, code) in codes.iter().enumerate() {
        if job_cancelled(&job_id) {
            break;
        }
        update_job(&job_id, |j| j.current = code.clone());
        let max_d = max_dates.get(code).cloned().unwrap_or_default();
        if !max_d.is_empty() && max_d >= end {
            update_job(&job_id, |j| j.cached += 1);
        } else {
            let s = if max_d.is_empty() {
                start.clone()
            } else {
                next_trading_day_async(&state, &max_d).await
            };
            if s >= end || (!max_d.is_empty() && s <= max_d) {
                update_job(&job_id, |j| j.cached += 1);
                update_job(&job_id, |j| j.done = idx as i64 + 1);
                continue;
            }
            let sd =
                crate::time::parse_ymd(&s).unwrap_or_else(|| crate::time::now_cn().date_naive());
            let ed =
                crate::time::parse_ymd(&end).unwrap_or_else(|| crate::time::now_cn().date_naive());
            match crate::store::ensure_kline_tx(
                &state.http,
                &state.db,
                state.ths.as_ref(),
                Some(&state.config.tdx),
                code,
                sd,
                ed,
            )
            .await
            {
                Ok(_) => update_job(&job_id, |j| j.fetched += 1),
                Err(e) => update_job(&job_id, |j| {
                    j.failed_count += 1;
                    j.failed.push(json!({"code": code, "error": e.message().chars().take(120).collect::<String>()}));
                }),
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await; // 频率限制（仅实际请求时）
        }
        update_job(&job_id, |j| j.done = idx as i64 + 1);
    }
    update_job(&job_id, |j| {
        j.current = String::new();
        j.finished = true;
    });
}

// ---------------------------------------------------------------- 北交所存量清理
#[derive(Clone, Default)]
struct BJPurgeState {
    task_id: String,
    status: String,
    finished: bool,
    dry_run: bool,
    deleted: Option<i64>,
    tables: Value,
    rebuilt_call_auction_days: i64,
    rebuilt_kline_year: bool,
    cache_cleared: i64,
    error: Option<String>,
    created: String,
}

fn bj_cell() -> &'static Mutex<Option<BJPurgeState>> {
    static B: OnceLock<Mutex<Option<BJPurgeState>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(None))
}

fn read_bj() -> Option<BJPurgeState> {
    bj_cell().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn update_bj(f: impl FnOnce(&mut BJPurgeState)) {
    let mut g = bj_cell().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = g.as_mut() {
        f(st);
    }
}

fn bj_public_state(st: &BJPurgeState) -> Value {
    json!({
        "task_id": st.task_id,
        "status": if st.status.is_empty() { "running" } else { &st.status },
        "finished": st.finished,
        "dry_run": st.dry_run,
        "deleted": st.deleted,
        "tables": st.tables,
        "rebuilt_call_auction_days": st.rebuilt_call_auction_days,
        "rebuilt_kline_year": st.rebuilt_kline_year,
        "cache_cleared": st.cache_cleared,
        "error": st.error,
        "created": st.created,
    })
}

#[derive(serde::Deserialize)]
struct BJPurgeQuery {
    #[serde(default)]
    dry_run: Option<String>,
}

async fn bj_purge_start(
    State(state): State<AppState>,
    user: AuthUser,
    crate::extract::ApiQuery(q): crate::extract::ApiQuery<BJPurgeQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    if !user.0.is_super_admin() {
        return Err(AppError::forbidden("权限不足"));
    }
    let dry_run =
        crate::extract::pydantic_bool_opt("dry_run", q.dry_run.as_deref())?.unwrap_or(false);
    if price_migrate::is_running() {
        return Err(AppError::conflict("数据迁移进行中，请稍后再清理北交所数据"));
    }
    {
        let mut g = bj_cell().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = g.as_ref() {
            if !st.finished {
                return Ok(success(json!({
                    "task_id": st.task_id,
                    "status": "running",
                    "dry_run": st.dry_run,
                    "message": "已有北交所清理任务在运行，请等待或沿用当前 task_id 轮询",
                })));
            }
        }
        let now = crate::time::now_cn();
        let task_id = format!("bj{}", now.format("%Y%m%d%H%M%S"));
        let created = now.to_rfc3339_opts(chrono::SecondsFormat::Micros, false);
        g.replace(BJPurgeState {
            task_id: task_id.clone(),
            status: "running".into(),
            finished: false,
            dry_run,
            deleted: None,
            tables: json!({}),
            rebuilt_call_auction_days: 0,
            rebuilt_kline_year: false,
            cache_cleared: 0,
            error: None,
            created,
        });
    }
    let st = state.clone();
    tokio::spawn(async move {
        match bj_purge::purge(&st, dry_run).await {
            Ok(res) => {
                update_bj(|s| {
                    s.finished = true;
                    s.status = "done".into();
                    s.deleted = Some(res.get("deleted").and_then(Value::as_i64).unwrap_or(0));
                    s.tables = res.get("tables").cloned().unwrap_or_else(|| json!({}));
                    s.dry_run = res
                        .get("dry_run")
                        .and_then(Value::as_bool)
                        .unwrap_or(dry_run);
                    s.rebuilt_call_auction_days = res
                        .get("rebuilt_call_auction_days")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    s.rebuilt_kline_year = res
                        .get("rebuilt_kline_year")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    s.cache_cleared = res
                        .get("cache_cleared")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                });
            }
            Err(e) => {
                tracing::error!("北交所存量清理失败: {}", e.message());
                let msg: String = e.message().chars().take(200).collect();
                update_bj(|s| {
                    s.finished = true;
                    s.status = "failed".into();
                    s.error = Some(msg);
                });
            }
        }
    });
    let st = read_bj().unwrap_or_default();
    Ok(success(json!({
        "task_id": st.task_id,
        "status": "running",
        "dry_run": st.dry_run,
    })))
}

async fn bj_purge_status(
    State(_state): State<AppState>,
    user: AuthUser,
    crate::extract::ApiPath(task_id): crate::extract::ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("data:read")?;
    if !user.0.is_super_admin() {
        return Err(AppError::forbidden("权限不足"));
    }
    let Some(st) = read_bj() else {
        return Err(AppError::not_found("task not found"));
    };
    if st.task_id != task_id {
        return Err(AppError::not_found("task not found"));
    }
    Ok(success(bj_public_state(&st)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    static BJ_HTTP_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn backup_dir_constant_matches_source() {
        assert_eq!(BACKUP_DIR, "/tmp/ffs-db-backup");
    }

    #[test]
    fn keep_minutes_constant() {
        assert_eq!(BACKUP_KEEP_MIN, 60);
    }

    async fn read_json(resp: axum::response::Response) -> (StatusCode, Value) {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap_or_default();
        let body = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
        (status, body)
    }

    #[tokio::test]
    async fn bj_purge_http_contract_auth_validation_tasks_and_polling() {
        let _guard = BJ_HTTP_LOCK.lock().await;
        let tmp = std::env::temp_dir().join(format!(
            "oneday-bj-http-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        db::set_dialect(Dialect::Sqlite);
        let cfg =
            crate::config::Config::for_test(&tmp, format!("sqlite://{}/stock.db", tmp.display()));
        let state = AppState::new(cfg).await.expect("state");
        state.bootstrap_security().await;
        *bj_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
        price_migrate::set_test_running(false);
        let user_id = db::fetch_scalar_i64(
            &state.db,
            "SELECT id FROM users WHERE role = 'super_admin' LIMIT 1",
            &[],
        )
        .await
        .unwrap()
        .unwrap();
        let token = crate::security::create_session(&state, user_id)
            .await
            .unwrap();
        crate::security::create_user(
            &state,
            "viewer",
            "viewer@example.com",
            "pw123456",
            "viewer",
            "V",
        )
        .await
        .unwrap();
        let viewer_id = db::fetch_scalar_i64(
            &state.db,
            "SELECT id FROM users WHERE username = ?",
            &[DbVal::text("viewer")],
        )
        .await
        .unwrap()
        .unwrap();
        let viewer_token = crate::security::create_session(&state, viewer_id)
            .await
            .unwrap();
        db::execute(
            &state.db,
            "INSERT INTO limit_up_pool (date, code, name) VALUES (?, ?, ?)",
            &[
                DbVal::text("20260101"),
                DbVal::text("830799"),
                DbVal::text("bj"),
            ],
        )
        .await
        .unwrap();
        let app = crate::app::build_app(state.clone());

        // 未登录 → 401（全站登录门禁）
        let req = Request::builder()
            .method("GET")
            .uri("/api/data/bj-purge/not-exist")
            .body(Body::empty())
            .unwrap();
        let (status, body) = read_json(app.clone().oneshot(req).await.unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["message"], "需要登录");

        // viewer 非超管 → 403
        let req = Request::builder()
            .method("POST")
            .uri("/api/data/bj-purge")
            .header("Authorization", format!("Bearer {viewer_token}"))
            .body(Body::empty())
            .unwrap();
        let (status, body) = read_json(app.clone().oneshot(req).await.unwrap()).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["code"], 403);

        // 非法 dry_run → 422（Pydantic 风格）
        let req = Request::builder()
            .method("POST")
            .uri("/api/data/bj-purge?dry_run=notabool")
            .header("Authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let (status, body) = read_json(app.clone().oneshot(req).await.unwrap()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["code"], 422);
        assert!(body["message"].as_str().unwrap_or("").contains("dry_run"));

        // 自动迁移运行中 → 409
        price_migrate::set_test_running(true);
        let req = Request::builder()
            .method("POST")
            .uri("/api/data/bj-purge?dry_run=true")
            .header("Authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let (status, body) = read_json(app.clone().oneshot(req).await.unwrap()).await;
        price_migrate::set_test_running(false);
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["message"], "数据迁移进行中，请稍后再清理北交所数据");

        // dry_run 任务：返回 running + 轮询到 done，预览计数且不删库
        let req = Request::builder()
            .method("POST")
            .uri("/api/data/bj-purge?dry_run=true")
            .header("Authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let (status, body) = read_json(app.clone().oneshot(req).await.unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        let task_id = body["data"]["task_id"].as_str().unwrap().to_string();
        assert!(
            task_id.starts_with("bj") && task_id.len() == 16,
            "task_id={task_id}"
        );
        assert_eq!(body["data"]["status"], "running");
        assert_eq!(body["data"]["dry_run"], true);
        let mut polled = body;
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let req = Request::builder()
                .method("GET")
                .uri(format!("/api/data/bj-purge/{task_id}"))
                .header("Authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let (status, b) = read_json(app.clone().oneshot(req).await.unwrap()).await;
            assert_eq!(status, StatusCode::OK);
            polled = b;
            if polled["data"]["finished"] == true {
                break;
            }
        }
        let data = &polled["data"];
        assert_eq!(data["status"], "done");
        assert_eq!(data["finished"], true);
        assert_eq!(data["dry_run"], true);
        assert_eq!(data["deleted"], 1);
        assert_eq!(data["tables"]["limit_up_pool"], 1);
        assert!(data["created"].as_str().unwrap().contains('+'));
        assert_eq!(
            db::count(
                &state.db,
                "SELECT COUNT(*) FROM limit_up_pool WHERE code = ?",
                &[DbVal::text("830799")]
            )
            .await
            .unwrap(),
            1
        );

        // 未知 / 不匹配 task_id → 404 task not found
        for bad in ["bj-unknown", "bj-mismatch"] {
            let req = Request::builder()
                .method("GET")
                .uri(format!("/api/data/bj-purge/{bad}"))
                .header("Authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let (status, body) = read_json(app.clone().oneshot(req).await.unwrap()).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body["message"], "task not found");
        }

        // 实际清理任务：删除 BJ 存量并写入 meta
        let req = Request::builder()
            .method("POST")
            .uri("/api/data/bj-purge?dry_run=false")
            .header("Authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let (status, body) = read_json(app.clone().oneshot(req).await.unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        let task_id = body["data"]["task_id"].as_str().unwrap().to_string();
        assert_eq!(body["data"]["dry_run"], false);
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let req = Request::builder()
                .method("GET")
                .uri(format!("/api/data/bj-purge/{task_id}"))
                .header("Authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let (_, b) = read_json(app.clone().oneshot(req).await.unwrap()).await;
            if b["data"]["finished"] == true {
                assert_eq!(b["data"]["status"], "done");
                assert_eq!(b["data"]["deleted"], 1);
                assert_eq!(b["data"]["rebuilt_kline_year"], false);
                assert_eq!(b["data"]["rebuilt_call_auction_days"], 0);
                break;
            }
        }
        assert_eq!(
            db::count(
                &state.db,
                "SELECT COUNT(*) FROM limit_up_pool WHERE code = ?",
                &[DbVal::text("830799")]
            )
            .await
            .unwrap(),
            0
        );
        assert_eq!(
            db::get_meta(&state.db, "bj_purged_v1")
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );

        // 已有未完成任务：直接返回现有 task_id + running + message
        {
            let mut g = bj_cell().lock().unwrap_or_else(|e| e.into_inner());
            g.replace(BJPurgeState {
                task_id: "bj-running".into(),
                status: "running".into(),
                finished: false,
                dry_run: true,
                tables: json!({}),
                created: "2026-01-01T00:00:00+08:00".into(),
                ..Default::default()
            });
        }
        let req = Request::builder()
            .method("POST")
            .uri("/api/data/bj-purge?dry_run=false")
            .header("Authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let (status, body) = read_json(app.clone().oneshot(req).await.unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["data"]["task_id"], "bj-running");
        assert_eq!(body["data"]["status"], "running");
        assert_eq!(body["data"]["dry_run"], true);
        assert_eq!(
            body["data"]["message"],
            "已有北交所清理任务在运行，请等待或沿用当前 task_id 轮询"
        );
        *bj_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = std::fs::remove_dir_all(&tmp);
    }
    #[tokio::test]
    async fn data_pool_etag_304_cache_and_sql_bj_filter() {
        let _g = BJ_HTTP_LOCK.lock().await;
        let tmp = std::env::temp_dir().join(format!(
            "oneday-pool-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        db::set_dialect(Dialect::Sqlite);
        let cfg = Config::for_test(&tmp, format!("sqlite://{}/stock.db", tmp.display()));
        let state = AppState::new(cfg).await.unwrap();
        state.bootstrap_security().await;
        let user_id = db::fetch_scalar_i64(
            &state.db,
            "SELECT id FROM users WHERE username = ?",
            &[DbVal::text("admin@admin.com")],
        )
        .await
        .unwrap()
        .unwrap_or(1);
        let token = crate::security::create_session(&state, user_id)
            .await
            .unwrap();
        for (d, c, n) in [
            ("20260101", "600000", "浦发"),
            ("20260101", "830799", "北交所"),
            ("20260102", "920001", "北交所2"),
            ("20260102", "000001", "平安"),
        ] {
            db::execute(
                &state.db,
                "INSERT INTO limit_up_pool (date, code, name) VALUES (?, ?, ?)",
                &[DbVal::text(d), DbVal::text(c), DbVal::text(n)],
            )
            .await
            .unwrap();
        }
        let app = crate::app::build_app(state.clone());
        let uri = "/api/data/pool?kind=limit_up&start=20260101&end=20260102";
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .header("Authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let etag = resp
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(resp
            .headers()
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("max-age=30"));
        let (status, body) = read_json(resp).await;
        assert_eq!(status, StatusCode::OK);
        let rows = body["data"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .all(|r| !matches!(r["code"].as_str(), Some(c) if crate::codes::is_bj_code(c))));
        // 重复请求命中本地缓存仍返回相同 body/ETag
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .header("Authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let resp2 = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp2.headers().get(header::ETAG).unwrap().to_str().unwrap(),
            etag
        );
        let (status2, body2) = read_json(resp2).await;
        assert_eq!(status2, StatusCode::OK);
        assert_eq!(body2, body);
        // If-None-Match -> 304 空 body
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .header("Authorization", format!("Bearer {token}"))
            .header("If-None-Match", &etag)
            .body(Body::empty())
            .unwrap();
        let resp3 = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp3.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(
            resp3.headers().get(header::ETAG).unwrap().to_str().unwrap(),
            etag
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
