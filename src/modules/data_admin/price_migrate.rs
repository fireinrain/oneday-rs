//! 旧库价格口径自动迁移（对齐 `app/data/kline_migrate.py` + `auto_migrate.py`）。
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use crate::db::{self, DbVal};
use crate::state::AppState;

#[derive(Clone)]
struct MigState {
    running: bool,
    stage: String,
    done: i64,
    total: i64,
    failed: i64,
    dropped: i64,
    message: String,
}

impl Default for MigState {
    fn default() -> Self {
        Self {
            running: false,
            stage: "idle".into(),
            done: 0,
            total: 0,
            failed: 0,
            dropped: 0,
            message: String::new(),
        }
    }
}

fn state_lock() -> &'static Mutex<MigState> {
    static S: OnceLock<Mutex<MigState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(MigState::default()))
}

fn set_state(f: impl FnOnce(&mut MigState)) {
    if let Ok(mut g) = state_lock().lock() {
        f(&mut g);
    }
}

#[cfg(test)]
static TEST_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 测试专用：模拟自动价格迁移运行中（供 bj-purge 409 契约测试）。
#[cfg(test)]
pub(crate) fn set_test_running(v: bool) {
    TEST_RUNNING.store(v, std::sync::atomic::Ordering::SeqCst);
}

/// 后台自动价格迁移是否正在运行（供 bj_purge 启动前检查）。
pub fn is_running() -> bool {
    #[cfg(test)]
    if TEST_RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        return true;
    }
    let g = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    g.running
}

pub fn status() -> Value {
    let g = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    json!({
        "running": g.running,
        "stage": g.stage,
        "done": g.done,
        "total": g.total,
        "failed": g.failed,
        "dropped": g.dropped,
        "message": g.message,
    })
}

fn retry_sec() -> u64 {
    std::env::var("PRICE_MIGRATE_RETRY_SEC")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1800)
}

/// 启动时检测旧口径/缺少 basis_date 的存量并后台自动迁移。
///
/// 对应 Python `auto_migrate.ensure_and_start()`：先初始化国家队口径标记 → 计算
/// 是否需要 daily / nt / history 升级 → 无需升级返回 `false`；已在运行返回 `false`；
/// 否则置状态并起后台任务（后台跑 `run_all`），返回 `true`。
pub async fn ensure_and_start(state: &AppState) -> bool {
    super::super::nationaltm::init_nt_kline_mode(state).await;
    let need_daily = crate::store::kline_price_mode(&state.db)
        .await
        .map(|m| m != "raw")
        .unwrap_or(false);
    let need_nt = super::super::nationaltm::nt_kline_mode(state).await != "raw";
    let need_hist = super::super::nationaltm::history_trace::needs_basis_upgrade(state).await;
    if !need_daily && !need_nt && !need_hist {
        return false;
    }
    {
        let g = state_lock().lock().unwrap_or_else(|e| e.into_inner());
        if g.running {
            return false;
        }
    }
    set_state(|g| {
        g.running = true;
        g.stage = if need_daily {
            "daily_kline"
        } else if need_nt {
            "nt_market_data"
        } else {
            "nt_history"
        }
        .into();
        g.done = 0;
        g.total = 0;
        g.failed = 0;
        g.dropped = 0;
        g.message = "服务启动检测到旧价格口径/历史成本存量，正在自动升级（无需手动操作）".into();
    });
    tracing::info!("检测到旧口径存量（daily={need_daily} nt={need_nt} nt_history={need_hist}），启动后台自动升级");
    let st = state.clone();
    tokio::spawn(async move {
        let (ok, did_price, did_hist) = run_all_inner(&st).await;
        set_state(|g| {
            g.running = false;
            if ok {
                g.stage = "done".into();
                g.message = if did_price {
                    "价格口径已全部切换为不复权原始价".into()
                } else if did_hist {
                    "国家队历史成本已按复权基准日重算完成".into()
                } else {
                    "自动升级已完成".into()
                };
            } else {
                g.stage = "error".into();
                g.message = "自动迁移异常，详情见日志（重启后会继续）".into();
            }
        });
    });
    true
}

/// 自动迁移主流程：daily_kline → nt_market_data → nt_history（必要时重算分析）。
/// 对齐 Python `auto_migrate._run()`；返回 `false` 表示异常（状态置 error）。
pub async fn run_all(state: &AppState) -> bool {
    run_all_inner(state).await.0
}

/// 返回 `(ok, did_price_migrate, did_hist_upgrade)`，用于对齐 Python `_run()` 的最终提示。
async fn run_all_inner(state: &AppState) -> (bool, bool, bool) {
    let mut did_price = false;
    let mut did_hist = false;
    let need_daily = crate::store::kline_price_mode(&state.db)
        .await
        .map(|m| m != "raw")
        .unwrap_or(false);
    if need_daily {
        let daily = run_daily(state).await;
        if !daily {
            return (false, did_price, did_hist);
        }
        did_price = true;
    }
    let need_hist = super::super::nationaltm::history_trace::needs_basis_upgrade(state).await;
    if super::super::nationaltm::nt_kline_mode(state).await != "raw" {
        let nt = run_nt(state, need_hist).await;
        if !nt {
            return (false, did_price, did_hist);
        }
        did_price = true;
    }
    if need_hist {
        set_state(|g| {
            g.stage = "nt_history".into();
            g.message = "旧版国家队历史成本缺少复权基准日，正在按新算法自动重算".into();
        });
        if let Err(e) =
            super::super::nationaltm::history_trace::run_history_trace(state, "full").await
        {
            tracing::warn!(
                "自动迁移：重算国家队历史成本失败：{}",
                e.message().chars().take(200).collect::<String>()
            );
        }
        // 无论重算是否失败，只要价格口径已是 raw，就必须补跑一次分析引擎
        // （_run_nt 在存在历史成本待升级时把分析延后到这里）。
        if super::super::nationaltm::nt_kline_mode(state).await == "raw" {
            set_state(|g| {
                g.stage = "nt_analysis".into();
                g.message = "国家队历史成本重算完成，正在重算分析引擎".into();
            });
            if let Err(e) = super::super::nationaltm::engine::run_analysis(state).await {
                tracing::warn!(
                    "自动迁移：历史成本重算后刷新分析引擎失败：{}",
                    e.message().chars().take(200).collect::<String>()
                );
            }
        }
        set_state(|g| g.message = "国家队历史成本已按复权基准日重算完成".into());
        did_hist = true;
    }
    (true, did_price, did_hist)
}

async fn run_daily(state: &AppState) -> bool {
    loop {
        let opts = DailyMigrateOptions {
            drop_failed_after: Some(3),
            workers: 4,
            log_every: 50,
            ..DailyMigrateOptions::default()
        };
        let res = migrate_daily(state, &opts).await;
        let status = res["status"].as_str().unwrap_or("");
        let total = res["codes"].as_i64().unwrap_or(0);
        let remaining = res["remaining"].as_i64().unwrap_or(0);
        let done = (total - remaining).max(0);
        set_state(|g| {
            g.stage = "daily_kline".into();
            g.total = total;
            g.done = done;
            g.failed = res["failed"].as_i64().unwrap_or(0);
            g.dropped = res["dropped"].as_i64().unwrap_or(0);
            g.message = format!("正在自动迁移日线为不复权原始价（已完成 {done}/{total}）");
        });
        if matches!(status, "already_raw" | "migrated") {
            tracing::info!(
                "自动迁移：daily_kline 完成（status={status} rows={}）",
                res["rows"]
            );
            return true;
        }
        tracing::warn!(
            "自动迁移：daily_kline 仍有 {remaining} 只未完成，{} 秒后重试",
            retry_sec()
        );
        tokio::time::sleep(std::time::Duration::from_secs(retry_sec())).await;
    }
}

async fn run_nt(state: &AppState, defer_analysis: bool) -> bool {
    loop {
        let opts = NtMigrateOptions {
            drop_failed_after: Some(3),
            workers: 3,
            progress: Some(std::sync::Arc::new(|processed, total, _ok, failed| {
                set_state(|g| {
                    g.stage = "nt_market_data".into();
                    g.total = total as i64;
                    g.done = processed as i64;
                    g.failed = failed as i64;
                    g.message = format!(
                        "正在自动迁移国家队日K为不复权原始价（本轮已处理 {processed}/{total}）"
                    );
                });
            })),
            ..NtMigrateOptions::default()
        };
        let res = migrate_nt(state, &opts).await;
        let status = res["status"].as_str().unwrap_or("");
        let total = res["targets"].as_i64().unwrap_or(0);
        let remaining = res["remaining"].as_i64().unwrap_or(0);
        let done = (total - remaining).max(0);
        set_state(|g| {
            g.stage = "nt_market_data".into();
            g.total = total;
            g.done = done;
            g.failed = res["failed"].as_i64().unwrap_or(0);
            g.dropped = res["dropped"].as_i64().unwrap_or(0);
            g.message = format!("正在自动迁移国家队日K为不复权原始价（已完成 {done}/{total}）");
        });
        if matches!(status, "already_raw" | "migrated") {
            tracing::info!("自动迁移：nt_market_data 完成（status={status}）");
            if status == "migrated" {
                if defer_analysis {
                    tracing::info!(
                        "自动迁移：国家队日K迁移完成，分析引擎留待历史成本升级后统一重算"
                    );
                } else {
                    set_state(|g| {
                        g.stage = "nt_analysis".into();
                        g.message = "国家队日K迁移完成，正在重算分析引擎".into();
                    });
                    if let Err(e) = super::super::nationaltm::engine::run_analysis(state).await {
                        tracing::warn!(
                            "自动迁移：重算国家队分析引擎失败：{}",
                            e.message().chars().take(200).collect::<String>()
                        );
                    }
                }
            }
            return true;
        }
        tracing::warn!(
            "自动迁移：nt_market_data 仍有 {remaining} 只未完成，{} 秒后重试",
            retry_sec()
        );
        tokio::time::sleep(std::time::Duration::from_secs(retry_sec())).await;
    }
}

/// 手动迁移日线选项（对齐 `kline_migrate.migrate(...)` 参数）。
#[derive(Clone, Debug, Default)]
pub struct DailyMigrateOptions {
    pub codes: Option<Vec<String>>,
    pub limit: Option<i64>,
    pub drop_failed: bool,
    pub dry_run: bool,
    pub log_every: i64,
    pub workers: usize,
    pub drop_failed_after: Option<i64>,
}

/// 国家队日K迁移进度回调：`(processed, total, ok, failed)`。
pub type NtProgress = std::sync::Arc<dyn Fn(usize, usize, usize, usize) + Send + Sync>;

/// 手动迁移国家队日K选项（对齐 `nationaltm.migrate.migrate_round(...)` 参数）。
#[derive(Clone, Default)]
pub struct NtMigrateOptions {
    pub codes: Option<Vec<String>>,
    pub workers: usize,
    pub drop_failed_after: Option<i64>,
    /// 每处理完一只票回调 `(processed, total, ok, failed)`。
    pub progress: Option<NtProgress>,
}

async fn marker(pool: &sqlx::AnyPool, prefix: &str, code: &str) -> Option<String> {
    db::get_meta(pool, &format!("{prefix}{code}"))
        .await
        .ok()
        .flatten()
}

fn parse_failn(v: Option<String>) -> i64 {
    v.and_then(|s| s.trim().parse::<i64>().ok()).unwrap_or(0)
}

async fn migrate_daily_code(state: &AppState, code: &str) -> (bool, String, usize) {
    let old = match db::fetch_all(
        &state.db,
        "SELECT date, amount, turnover FROM daily_kline WHERE code = ?",
        &[DbVal::text(code)],
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            return (
                false,
                format!(
                    "读取旧日线失败: {}",
                    e.message().chars().take(100).collect::<String>()
                ),
                0,
            )
        }
    };
    if old.is_empty() {
        return (false, "旧库无该票日线".into(), 0);
    }
    let mut old_counts: HashMap<String, usize> = HashMap::new();
    let mut years: Vec<String> = Vec::new();
    for r in &old {
        if let Some(d) = r.get("date").and_then(Value::as_str) {
            if d.len() >= 4 {
                let y = d[..4].to_string();
                *old_counts.entry(y.clone()).or_insert(0) += 1;
                years.push(y);
            }
        }
    }
    years.sort();
    years.dedup();
    let mut aux: HashMap<String, (Option<f64>, Option<f64>)> = HashMap::new();
    for r in &old {
        if let Some(d) = r.get("date").and_then(Value::as_str) {
            aux.insert(
                d.to_string(),
                (
                    r.get("amount").and_then(Value::as_f64),
                    r.get("turnover").and_then(Value::as_f64),
                ),
            );
        }
    }
    let mut new_rows = Vec::new();
    for y in &years {
        let (s, e) = match (
            chrono::NaiveDate::from_ymd_opt(y.parse::<i32>().unwrap_or(0), 1, 1),
            chrono::NaiveDate::from_ymd_opt(y.parse::<i32>().unwrap_or(0), 12, 31),
        ) {
            (Some(a), Some(b)) => (a, b),
            _ => continue,
        };
        let got = match crate::store::fetch_kline_fallback_rows(
            &state.http,
            state.ths.as_ref(),
            Some(&state.config.tdx),
            code,
            s,
            e,
        )
        .await
        {
            Ok(r) => r,
            Err(err) => {
                return (
                    false,
                    format!(
                        "{y} 抓取异常: {}",
                        err.message().chars().take(120).collect::<String>()
                    ),
                    0,
                )
            }
        };
        let n_old = old_counts.get(y).copied().unwrap_or(0);
        if n_old > 0 && (got.len() as f64) < n_old as f64 * 0.8 {
            return (
                false,
                format!("{y} 重抓 {} 行 << 旧 {} 行", got.len(), n_old),
                0,
            );
        }
        for mut r in got {
            let d = r
                .get("date")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !d.starts_with(y.as_str()) {
                continue;
            }
            if let Some((amt, to)) = aux.get(&d) {
                let amt_null = r.get("amount").map(Value::is_null).unwrap_or(true);
                if amt_null {
                    r.insert("amount".into(), json!(amt));
                }
                if r.get("turnover").map(Value::is_null).unwrap_or(true) {
                    r.insert("turnover".into(), json!(to));
                }
            }
            r.insert("code".into(), json!(code));
            new_rows.push(r);
        }
    }
    if new_rows.is_empty() {
        return (false, "未抓到任何原始日线".into(), 0);
    }
    match crate::factor::sync_adj_factor(&state.http, &state.db, code, true).await {
        Ok(true) => {}
        _ => return (false, "复权因子同步失败".into(), 0),
    }
    if let Err(e) = db::replace_rows(
        &state.db,
        "DELETE FROM daily_kline WHERE code = ?",
        &[DbVal::text(code)],
        "daily_kline",
        &new_rows,
        &["code", "date"],
    )
    .await
    {
        return (false, format!("整票替换旧日线失败: {}", e.message()), 0);
    }
    (true, String::new(), new_rows.len())
}

/// 手动/自动日线迁移（对齐 `kline_migrate.migrate`，支持 codes/limit/dry_run/drop_failed）。
pub async fn migrate_daily(state: &AppState, opts: &DailyMigrateOptions) -> Value {
    let mode = crate::store::kline_price_mode(&state.db)
        .await
        .unwrap_or_else(|_| "raw".into());
    let codes_rows = db::fetch_all(
        &state.db,
        "SELECT DISTINCT code FROM daily_kline ORDER BY code",
        &[],
    )
    .await
    .unwrap_or_default();
    let mut universe: Vec<String> = codes_rows
        .into_iter()
        .filter_map(|r| r.get("code").and_then(|v| v.as_str()).map(str::to_string))
        .filter(|c| !crate::codes::is_bj_code(c))
        .collect();
    if let Some(list) = &opts.codes {
        let wanted: std::collections::HashSet<String> = crate::codes::drop_bj_codes(
            list.iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        )
        .into_iter()
        .collect();
        universe.retain(|c| wanted.contains(c));
    }
    if mode == "raw" {
        return json!({
            "status": "already_raw",
            "mode": mode,
            "codes": universe.len(),
            "message": "daily_kline 已是原始价口径，无需迁移",
        });
    }
    let mut pending = Vec::new();
    for c in &universe {
        if marker(&state.db, "mkraw:done:", c).await.as_deref() != Some("1") {
            pending.push(c.clone());
        }
    }
    if let Some(lim) = opts.limit {
        pending.truncate(lim.max(0) as usize);
    }
    if opts.dry_run {
        return json!({
            "status": "dry_run",
            "mode": mode,
            "codes": universe.len(),
            "pending": pending.len(),
            "sample": pending.iter().take(10).cloned().collect::<Vec<_>>(),
        });
    }
    let mut processed = 0i64;
    let mut ok_n = 0i64;
    let mut failed_n = 0i64;
    let mut total_rows = 0usize;
    let mut failures: Vec<Value> = Vec::new();
    if !pending.is_empty() {
        let _ = crate::store::set_kline_price_mode(&state.db, "migrating").await;
        let n_workers = opts.workers.max(1).min(pending.len());
        use futures::StreamExt;
        let outcomes: Vec<(String, (bool, String, usize))> =
            futures::stream::iter(pending.iter().cloned().map(|code| {
                let st = state.clone();
                async move {
                    let out = migrate_daily_code(&st, &code).await;
                    (code, out)
                }
            }))
            .buffered(n_workers)
            .collect()
            .await;
        for (code, (ok, msg, nrows)) in outcomes {
            processed += 1;
            if ok {
                ok_n += 1;
                total_rows += nrows;
                let _ = db::set_meta(&state.db, &format!("mkraw:done:{code}"), "1").await;
                if marker(&state.db, "mkraw:fail:", &code)
                    .await
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
                {
                    let _ = db::set_meta(&state.db, &format!("mkraw:fail:{code}"), "").await;
                    let _ = db::set_meta(&state.db, &format!("mkraw:failn:{code}"), "").await;
                }
            } else {
                failed_n += 1;
                let short: String = msg.chars().take(200).collect();
                failures.push(json!([code, short]));
                let _ = db::set_meta(&state.db, &format!("mkraw:fail:{code}"), &short).await;
                let prev = parse_failn(marker(&state.db, "mkraw:failn:", &code).await);
                let _ = db::set_meta(
                    &state.db,
                    &format!("mkraw:failn:{code}"),
                    &(prev + 1).to_string(),
                )
                .await;
                tracing::warn!("迁移失败 {code}: {short}");
            }
            if opts.log_every > 0
                && (processed % opts.log_every == 0 || processed as usize == pending.len())
            {
                tracing::info!(
                    "迁移进度 {processed}/{}（成功 {ok_n} 失败 {failed_n}，累计 {total_rows} 行）",
                    pending.len()
                );
            }
        }
    }
    finalize_daily(
        state, &universe, failures, mode, processed, ok_n, failed_n, total_rows, opts,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn finalize_daily(
    state: &AppState,
    universe: &[String],
    failures: Vec<Value>,
    mode: String,
    processed: i64,
    ok_n: i64,
    failed_n: i64,
    total_rows: usize,
    opts: &DailyMigrateOptions,
) -> Value {
    let mut remaining: Vec<String> = Vec::new();
    for c in universe {
        if marker(&state.db, "mkraw:done:", c).await.as_deref() != Some("1") {
            remaining.push(c.clone());
        }
    }
    let mut dropped: Vec<String> = Vec::new();
    if (opts.drop_failed || opts.drop_failed_after.is_some()) && !remaining.is_empty() {
        let mut to_drop: Vec<String> = Vec::new();
        if opts.drop_failed {
            for c in &remaining {
                if marker(&state.db, "mkraw:fail:", c)
                    .await
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false)
                {
                    to_drop.push(c.clone());
                }
            }
        } else {
            let thr = opts.drop_failed_after.unwrap_or(1).max(1);
            let total_n = universe.len();
            let done_n = total_n.saturating_sub(remaining.len());
            let allow_drop = total_n <= 10 || (done_n as f64) >= 0.8 * total_n as f64;
            if !allow_drop {
                let mut any_fail = false;
                for c in &remaining {
                    if marker(&state.db, "mkraw:fail:", c)
                        .await
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                    {
                        any_fail = true;
                        break;
                    }
                }
                if any_fail {
                    tracing::error!("自动迁移大面积失败（已完成 {done_n}/{total_n}），暂不自动丢弃失败票，等待下轮重试");
                }
            }
            if allow_drop {
                for c in &remaining {
                    if !marker(&state.db, "mkraw:fail:", c)
                        .await
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let n_fail = parse_failn(marker(&state.db, "mkraw:failn:", c).await);
                    if n_fail >= thr {
                        to_drop.push(c.clone());
                    }
                }
            }
        }
        for c in to_drop {
            let _ = db::execute(
                &state.db,
                "DELETE FROM daily_kline WHERE code = ?",
                &[DbVal::text(&c)],
            )
            .await;
            let _ = db::set_meta(&state.db, &format!("mkraw:done:{c}"), "1").await;
            let _ = db::set_meta(&state.db, &format!("mkraw:fail:{c}"), "").await;
            let _ = db::set_meta(&state.db, &format!("mkraw:failn:{c}"), "").await;
            dropped.push(c);
        }
        if !dropped.is_empty() {
            tracing::warn!(
                "迁移自动/手动丢弃 {} 只持续抓取失败的票（删除其旧日线并放行）：{}",
                dropped.len(),
                dropped
                    .iter()
                    .take(20)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
        remaining.clear();
        for c in universe {
            if marker(&state.db, "mkraw:done:", c).await.as_deref() != Some("1") {
                remaining.push(c.clone());
            }
        }
    }
    let mut base = json!({
        "mode_before": mode,
        "codes": universe.len(),
        "processed": processed,
        "ok": ok_n,
        "failed": failed_n,
        "rows": total_rows,
        "remaining": remaining.len(),
        "remaining_sample": remaining.iter().take(10).cloned().collect::<Vec<_>>(),
        "failures": failures.into_iter().take(20).collect::<Vec<_>>(),
        "dropped": dropped.len(),
        "dropped_sample": dropped.iter().take(10).cloned().collect::<Vec<_>>(),
    });
    if !remaining.is_empty() {
        if let Some(m) = base.as_object_mut() {
            m.insert("status".into(), json!("partial"));
            m.insert("mode".into(), json!("migrating"));
            m.insert(
                "message".into(),
                json!(format!(
                    "仍有 {} 只股票未完成迁移（保持 migrating，未迁完的票无因子表原样返回）；重跑脚本会从断点继续（已完成的票自动跳过）",
                    remaining.len()
                )),
            );
        }
        return base;
    }
    let _ = crate::store::set_kline_price_mode(&state.db, "raw").await;
    let _ = crate::store::delete_meta_prefix(&state.db, "mkraw:").await;
    let _ = db::refresh_kline_year_stat(&state.db).await;
    if let Some(m) = base.as_object_mut() {
        m.insert("status".into(), json!("migrated"));
        m.insert("mode".into(), json!("raw"));
        m.insert(
            "message".into(),
            json!("迁移完成：daily_kline 已切换为原始不复权价口径"),
        );
    }
    base
}

pub async fn migrate_daily_round(state: &AppState, drop_failed_after: Option<i64>) -> Value {
    let opts = DailyMigrateOptions {
        drop_failed_after,
        ..DailyMigrateOptions::default()
    };
    migrate_daily(state, &opts).await
}

async fn migrate_nt_code(state: &AppState, code: &str) -> (bool, String, usize) {
    let rows =
        match super::super::nationaltm::fetch::fetch_daily_kline_full(state, code, true).await {
            Some(r) => r,
            None => return (false, "抓取失败".into(), 0),
        };
    if rows.is_empty() {
        return (false, "抓取为空".into(), 0);
    }
    if let Err(e) = db::replace_rows(
        &state.db,
        "DELETE FROM nt_market_data WHERE ts_code = ?",
        &[DbVal::text(code)],
        "nt_market_data",
        &rows,
        &["ts_code", "trade_date"],
    )
    .await
    {
        return (false, format!("整票替换旧日K失败: {}", e.message()), 0);
    }
    let code6 = code.split('.').next().unwrap_or(code);
    if let Err(e) = crate::factor::sync_adj_factor(&state.http, &state.db, code6, true).await {
        tracing::warn!("国家队日K迁移同步因子失败 {code}: {}", e.message());
    }
    (true, String::new(), rows.len())
}

/// 国家队日K迁移（对齐 `nationaltm.migrate.migrate_round`，支持 codes/workers/drop_failed_after）。
pub async fn migrate_nt(state: &AppState, opts: &NtMigrateOptions) -> Value {
    let mode = super::super::nationaltm::nt_kline_mode(state).await;
    let targets: Vec<String> = match &opts.codes {
        Some(list) => crate::codes::drop_bj_codes(
            list.iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        ),
        None => {
            let rows = db::fetch_all(
                &state.db,
                "SELECT DISTINCT ts_code FROM nt_market_data ORDER BY ts_code",
                &[],
            )
            .await
            .unwrap_or_default();
            rows.into_iter()
                .filter_map(|r| {
                    r.get("ts_code")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .filter(|c| !crate::codes::is_bj_ts_code(c))
                .collect()
        }
    };
    if mode == "raw" {
        return json!({
            "status": "already_raw",
            "mode": mode,
            "targets": targets.len(),
            "remaining": 0,
            "dropped": 0,
            "ok": 0,
            "failed": 0,
        });
    }
    let mut pending = Vec::new();
    for c in &targets {
        if marker(&state.db, "ntmkraw:done:", c).await.as_deref() != Some("1") {
            pending.push(c.clone());
        }
    }
    let mut ok_n = 0i64;
    let mut failed_n = 0i64;
    let mut failures: Vec<Value> = Vec::new();
    if !pending.is_empty() {
        let _ = db::set_meta(&state.db, "nt_kline_price_mode", "migrating").await;
        let n_workers = opts.workers.max(1).min(pending.len());
        use futures::StreamExt;
        let mut stream = futures::stream::iter(pending.iter().cloned().map(|code| {
            let st = state.clone();
            async move {
                let out = migrate_nt_code(&st, &code).await;
                (code, out)
            }
        }))
        .buffered(n_workers);
        let total_n = targets.len();
        let mut processed = 0usize;
        while let Some((code, (ok, msg, _n))) = stream.next().await {
            processed += 1;
            if ok {
                ok_n += 1;
                let _ = db::set_meta(&state.db, &format!("ntmkraw:done:{code}"), "1").await;
                if marker(&state.db, "ntmkraw:fail:", &code)
                    .await
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
                {
                    let _ = db::set_meta(&state.db, &format!("ntmkraw:fail:{code}"), "").await;
                    let _ = db::set_meta(&state.db, &format!("ntmkraw:failn:{code}"), "").await;
                }
            } else {
                failed_n += 1;
                let short: String = msg.chars().take(200).collect();
                failures.push(json!([code, short]));
                let _ = db::set_meta(&state.db, &format!("ntmkraw:fail:{code}"), &short).await;
                let prev = parse_failn(marker(&state.db, "ntmkraw:failn:", &code).await);
                let _ = db::set_meta(
                    &state.db,
                    &format!("ntmkraw:failn:{code}"),
                    &(prev + 1).to_string(),
                )
                .await;
                tracing::warn!("国家队日K迁移失败 {code}: {short}");
            }
            if let Some(cb) = &opts.progress {
                cb(processed, total_n, ok_n as usize, failed_n as usize);
            }
        }
    }
    let mut remaining: Vec<String> = Vec::new();
    for c in &targets {
        if marker(&state.db, "ntmkraw:done:", c).await.as_deref() != Some("1") {
            remaining.push(c.clone());
        }
    }
    let mut dropped: Vec<String> = Vec::new();
    if let Some(thr) = opts.drop_failed_after {
        if !remaining.is_empty() {
            let thr = thr.max(1);
            let total_n = targets.len();
            let done_n = total_n.saturating_sub(remaining.len());
            let allow_drop = total_n <= 10 || (done_n as f64) >= 0.8 * total_n as f64;
            if !allow_drop {
                let mut any_fail = false;
                for c in &remaining {
                    if marker(&state.db, "ntmkraw:fail:", c)
                        .await
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                    {
                        any_fail = true;
                        break;
                    }
                }
                if any_fail {
                    tracing::error!("国家队日K迁移大面积失败（已完成 {done_n}/{total_n}），暂不自动丢弃失败票，等待下轮重试");
                }
            }
            if allow_drop {
                let mut to_drop = Vec::new();
                for c in &remaining {
                    if !marker(&state.db, "ntmkraw:fail:", c)
                        .await
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let n_fail = parse_failn(marker(&state.db, "ntmkraw:failn:", c).await);
                    if n_fail >= thr {
                        to_drop.push(c.clone());
                    }
                }
                for c in to_drop {
                    let _ = db::execute(
                        &state.db,
                        "DELETE FROM nt_market_data WHERE ts_code = ?",
                        &[DbVal::text(&c)],
                    )
                    .await;
                    let _ = db::set_meta(&state.db, &format!("ntmkraw:done:{c}"), "1").await;
                    let _ = db::set_meta(&state.db, &format!("ntmkraw:fail:{c}"), "").await;
                    let _ = db::set_meta(&state.db, &format!("ntmkraw:failn:{c}"), "").await;
                    dropped.push(c);
                }
                if !dropped.is_empty() {
                    tracing::warn!(
                        "国家队日K迁移丢弃 {} 只持续抓取失败的票（删除其旧行并放行）：{}",
                        dropped.len(),
                        dropped
                            .iter()
                            .take(20)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(",")
                    );
                }
                remaining.retain(|c| !dropped.contains(c));
            }
        }
    }
    let mut base = json!({
        "mode_before": mode,
        "targets": targets.len(),
        "ok": ok_n,
        "failed": failed_n,
        "remaining": remaining.len(),
        "remaining_sample": remaining.iter().take(10).cloned().collect::<Vec<_>>(),
        "dropped": dropped.len(),
        "dropped_sample": dropped.iter().take(10).cloned().collect::<Vec<_>>(),
        "failures": failures.into_iter().take(20).collect::<Vec<_>>(),
    });
    if !remaining.is_empty() {
        if let Some(m) = base.as_object_mut() {
            m.insert("status".into(), json!("partial"));
            m.insert("mode".into(), json!("migrating"));
            m.insert(
                "message".into(),
                json!(format!(
                    "仍有 {} 只股票未完成国家队日K迁移，下轮重试",
                    remaining.len()
                )),
            );
        }
        return base;
    }
    let _ = db::set_meta(&state.db, "nt_kline_price_mode", "raw").await;
    let _ = crate::store::delete_meta_prefix(&state.db, "ntmkraw:").await;
    if let Some(m) = base.as_object_mut() {
        m.insert("status".into(), json!("migrated"));
        m.insert("mode".into(), json!("raw"));
        m.insert("message".into(), json!("国家队日K已切换为不复权原始价口径"));
    }
    base
}

pub async fn migrate_nt_round(state: &AppState, drop_failed_after: Option<i64>) -> Value {
    let opts = NtMigrateOptions {
        drop_failed_after,
        ..NtMigrateOptions::default()
    };
    migrate_nt(state, &opts).await
}

/// 供 CLI/测试清理使用：已迁移标记。
#[allow(dead_code)]
pub async fn reset_markers(pool: &sqlx::AnyPool) {
    let _ = crate::store::delete_meta_prefix(pool, "mkraw:").await;
    let _ = crate::store::delete_meta_prefix(pool, "ntmkraw:").await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::state::AppState;
    use axum::{
        extract::{Query, State},
        routing::get,
        Json, Router,
    };
    use std::collections::HashSet;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    static SEQ: AtomicUsize = AtomicUsize::new(0);
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[derive(Default)]
    struct MockCfg {
        fail_codes: Mutex<HashSet<String>>,
    }

    async fn kline_handler(
        State(cfg): State<Arc<MockCfg>>,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        let param = q.get("param").cloned().unwrap_or_default();
        let key = param.split(',').next().unwrap_or("sh600000").to_string();
        let code = key.chars().skip(2).collect::<String>();
        let fail = cfg.fail_codes.lock().unwrap().contains(&code);
        let rows = if fail {
            vec![vec!["2024-01-02", "9.00", "9.50", "9.60", "8.90", "1000"]]
        } else {
            vec![
                vec!["2024-01-02", "10.00", "10.50", "10.60", "9.90", "1000"],
                vec!["2024-01-03", "10.50", "11.00", "11.10", "10.40", "1200"],
            ]
        };
        Json(json!({"data": {key.clone(): {"day": rows}}}))
    }

    async fn nt_kline_handler() -> Json<Value> {
        Json(json!({"data": {"klines": [
            "2024-01-02,10.00,10.50,10.60,9.90,1000,1000000",
            "2024-01-03,10.50,11.00,11.10,10.40,2000,2000000"
        ]}}))
    }

    async fn sina_factor_handler() -> String {
        "var x = {\"data\":[{\"d\":\"2024-01-02\",\"f\":\"1.25\"}]};".to_string()
    }

    async fn history_handler() -> Json<Value> {
        Json(json!({"result": {"data": [
            {"END_DATE": "2024-01-03 00:00:00", "HOLDER_NAME": "测试机构", "HOLD_NUM": "100000"}
        ]}}))
    }

    async fn new_state(label: &str) -> AppState {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "oneday-price-migrate-{}-{}-{}",
            std::process::id(),
            label,
            seq
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let db_file = dir.join("stock.db");
        let url = format!("sqlite://{}?mode=rwc", db_file.display());
        let cfg = Config::for_test(&dir, url);
        AppState::new(cfg).await.expect("test app state")
    }

    fn daily_row(code: &str, date: &str, close: f64) -> crate::db::RowMap {
        crate::db::RowMap::from_iter([
            ("code".to_string(), json!(code)),
            ("date".to_string(), json!(date)),
            ("open".to_string(), json!(close * 0.99)),
            ("close".to_string(), json!(close)),
            ("high".to_string(), json!(close * 1.01)),
            ("low".to_string(), json!(close * 0.98)),
            ("volume".to_string(), json!(500.0)),
            ("amount".to_string(), json!(123456.0)),
            ("turnover".to_string(), json!(0.025)),
        ])
    }

    async fn seed_daily(st: &AppState, codes: &[String]) {
        crate::store::clear_price_mode_cache();
        let mut rows = Vec::new();
        for c in codes {
            rows.push(daily_row(c, "20240102", 99.0));
            rows.push(daily_row(c, "20240103", 98.0));
        }
        db::upsert_many(&st.db, "daily_kline", &rows, &["code", "date"])
            .await
            .unwrap();
        db::set_meta(&st.db, "kline_price_mode", "legacy_qfq")
            .await
            .unwrap();
    }

    fn codes_11() -> Vec<String> {
        (0..11).map(|i| format!("6000{:02}", i)).collect()
    }

    #[tokio::test]
    async fn offline_fixture_daily_nt_history_migration() {
        let _env_guard = ENV_LOCK.lock().await;
        let mock_cfg = Arc::new(MockCfg::default());
        let app = Router::new()
            .route("/fqkline", get(kline_handler))
            .route("/ntkline", get(nt_kline_handler))
            .route("/company/{*rest}", get(sina_factor_handler))
            .route("/history", get(history_handler))
            .with_state(mock_cfg.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://{addr}");
        std::env::set_var("TENCENT_KLINE_URL", format!("{base}/fqkline"));
        std::env::set_var("EASTMONEY_KLINE_URL", format!("{base}/ntkline"));
        std::env::set_var(
            "SINA_FACTOR_URL",
            format!("{base}/company/{{sym}}/{{kind}}.js"),
        );
        std::env::set_var("EASTMONEY_HISTORY_URL", format!("{base}/history"));
        std::env::set_var("EASTMONEY_FACTOR_URL", format!("{base}/emfactor"));
        std::env::set_var("PRICE_MIGRATE_RETRY_SEC", "0");

        // 1) 80% 护栏：11 只中 3 只失败（8/11 < 80%），即使达到失败轮次也不自动丢弃
        let st_guard = new_state("guard").await;
        let codes = codes_11();
        seed_daily(&st_guard, &codes).await;
        {
            let mut f = mock_cfg.fail_codes.lock().unwrap();
            f.clear();
            f.extend(
                ["600008", "600009", "600010"]
                    .into_iter()
                    .map(str::to_string),
            );
        }
        let r = migrate_daily_round(&st_guard, Some(1)).await;
        assert_eq!(r["status"], "partial");
        assert_eq!(r["codes"], 11);
        assert_eq!(r["ok"], 8);
        assert_eq!(r["failed"], 3);
        assert_eq!(r["dropped"], 0);
        assert_eq!(r["remaining"], 3);
        assert_eq!(
            db::get_meta(&st_guard.db, "mkraw:failn:600008")
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            db::count(
                &st_guard.db,
                "SELECT COUNT(*) FROM daily_kline WHERE code = ?",
                &[DbVal::text("600008")]
            )
            .await
            .unwrap(),
            2
        );
        assert_eq!(
            crate::store::kline_price_mode(&st_guard.db).await.unwrap(),
            "migrating"
        );
        // 成功票已写入原始价并清理旧值；失败票仍保留旧数据等待下轮
        assert_eq!(
            db::fetch_scalar_f64(
                &st_guard.db,
                "SELECT close FROM daily_kline WHERE code = ? AND date = ?",
                &[DbVal::text("600000"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(10.5)
        );
        assert_eq!(
            db::fetch_scalar_f64(
                &st_guard.db,
                "SELECT close FROM daily_kline WHERE code = ? AND date = ?",
                &[DbVal::text("600008"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(99.0)
        );

        // 2) 断点标记：已标记 mkraw:done 的票跳过，不被重新覆盖
        let st_resume = new_state("resume").await;
        let pair = vec!["600000".to_string(), "600001".to_string()];
        seed_daily(&st_resume, &pair).await;
        db::set_meta(&st_resume.db, "mkraw:done:600001", "1")
            .await
            .unwrap();
        mock_cfg.fail_codes.lock().unwrap().clear();
        let r = migrate_daily_round(&st_resume, None).await;
        assert_eq!(r["status"], "migrated");
        assert_eq!(r["processed"], 1);
        assert_eq!(r["ok"], 1);
        assert!(db::get_meta(&st_resume.db, "mkraw:done:600001")
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            db::fetch_scalar_f64(
                &st_resume.db,
                "SELECT close FROM daily_kline WHERE code = ? AND date = ?",
                &[DbVal::text("600001"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(99.0)
        );
        assert_eq!(
            db::fetch_scalar_f64(
                &st_resume.db,
                "SELECT close FROM daily_kline WHERE code = ? AND date = ?",
                &[DbVal::text("600000"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(10.5)
        );
        // 重抓结果 null 的 amount/turnover 保留旧辅助字段
        assert_eq!(
            db::fetch_scalar_f64(
                &st_resume.db,
                "SELECT amount FROM daily_kline WHERE code = ? AND date = ?",
                &[DbVal::text("600000"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(123456.0)
        );
        assert_eq!(
            db::fetch_scalar_f64(
                &st_resume.db,
                "SELECT turnover FROM daily_kline WHERE code = ? AND date = ?",
                &[DbVal::text("600000"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(0.025)
        );
        assert_eq!(
            crate::store::kline_price_mode(&st_resume.db).await.unwrap(),
            "raw"
        );

        // 3) 失败轮次达到阈值且完成度 >= 80%：丢弃失败票并最终切换 raw
        let st_drop = new_state("drop").await;
        seed_daily(&st_drop, &codes).await;
        mock_cfg.fail_codes.lock().unwrap().clear();
        mock_cfg
            .fail_codes
            .lock()
            .unwrap()
            .insert("600010".to_string());
        let r = migrate_daily_round(&st_drop, Some(1)).await;
        assert_eq!(r["status"], "migrated");
        assert_eq!(r["dropped"], 1);
        assert_eq!(r["remaining"], 0);
        assert_eq!(
            db::count(
                &st_drop.db,
                "SELECT COUNT(*) FROM daily_kline WHERE code = ?",
                &[DbVal::text("600010")]
            )
            .await
            .unwrap(),
            0
        );
        assert!(db::get_meta(&st_drop.db, "mkraw:done:600010")
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            crate::store::kline_price_mode(&st_drop.db).await.unwrap(),
            "raw"
        );
        assert_eq!(
            db::count(&st_drop.db, "SELECT COUNT(*) FROM daily_kline", &[])
                .await
                .unwrap(),
            20
        );

        // 4) 国家队日K + 历史成本迁移路径
        crate::store::clear_price_mode_cache();
        let st_nt = new_state("nt").await;
        let old_nt: Vec<crate::db::RowMap> = vec![
            crate::db::RowMap::from_iter([
                ("ts_code".to_string(), json!("600000.SH")),
                ("trade_date".to_string(), json!("20240102")),
                ("open".to_string(), json!(88.0)),
                ("close".to_string(), json!(88.0)),
                ("high".to_string(), json!(88.0)),
                ("low".to_string(), json!(88.0)),
                ("volume".to_string(), json!(1.0)),
                ("amount".to_string(), json!(1.0)),
            ]),
            crate::db::RowMap::from_iter([
                ("ts_code".to_string(), json!("600000.SH")),
                ("trade_date".to_string(), json!("20240103")),
                ("open".to_string(), json!(89.0)),
                ("close".to_string(), json!(89.0)),
                ("high".to_string(), json!(89.0)),
                ("low".to_string(), json!(89.0)),
                ("volume".to_string(), json!(1.0)),
                ("amount".to_string(), json!(1.0)),
            ]),
        ];
        db::upsert_many(
            &st_nt.db,
            "nt_market_data",
            &old_nt,
            &["ts_code", "trade_date"],
        )
        .await
        .unwrap();
        db::set_meta(&st_nt.db, "nt_kline_price_mode", "legacy_qfq")
            .await
            .unwrap();
        mock_cfg.fail_codes.lock().unwrap().clear();
        let r = migrate_nt_round(&st_nt, Some(1)).await;
        assert_eq!(r["status"], "migrated");
        assert_eq!(r["ok"], 1);
        assert_eq!(r["failed"], 0);
        assert_eq!(
            db::fetch_scalar_f64(
                &st_nt.db,
                "SELECT close FROM nt_market_data WHERE ts_code = ? AND trade_date = ?",
                &[DbVal::text("600000.SH"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(10.5)
        );
        assert_eq!(
            db::fetch_scalar_f64(
                &st_nt.db,
                "SELECT amount FROM nt_market_data WHERE ts_code = ? AND trade_date = ?",
                &[DbVal::text("600000.SH"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(1000000.0)
        );
        assert_eq!(
            db::fetch_scalar_str(
                &st_nt.db,
                "SELECT value FROM meta WHERE key = ?",
                &[DbVal::text("nt_kline_price_mode")]
            )
            .await
            .unwrap()
            .as_deref(),
            Some("raw")
        );
        let factor_n = db::count(
            &st_nt.db,
            "SELECT COUNT(*) FROM adj_factor WHERE code = ?",
            &[DbVal::text("600000")],
        )
        .await
        .unwrap();
        assert!(factor_n >= 1);

        // 历史成本：basis_date 为空 => needs_basis_upgrade；离线考古后写入复权基准日
        let shareholder = crate::db::RowMap::from_iter([
            ("id".to_string(), json!(1)),
            ("ts_code".to_string(), json!("600000.SH")),
            ("ann_date".to_string(), json!("20240105")),
            ("end_date".to_string(), json!("20240103")),
            ("report_type".to_string(), json!("TOP10")),
            ("holder_name".to_string(), json!("测试机构")),
            ("hold_amount".to_string(), json!(10.0)),
            ("hold_ratio".to_string(), json!(0.1)),
            ("chg_amount".to_string(), json!(0.0)),
            ("rank".to_string(), json!(1)),
        ]);
        db::upsert_row(
            &st_nt.db,
            "nt_shareholders",
            &shareholder,
            &["ts_code", "holder_name", "end_date", "report_type"],
        )
        .await
        .unwrap();
        let old_cost = crate::db::RowMap::from_iter([
            ("ts_code".to_string(), json!("600000.SH")),
            ("holder_name".to_string(), json!("测试机构")),
            ("hist_cost".to_string(), json!(1.0)),
            ("total_invest".to_string(), json!(0.0)),
            ("total_shares".to_string(), json!(0.0)),
            ("first_buy_date".to_string(), json!("20240103")),
            ("calc_date".to_string(), json!("2024-01-03 00:00:00")),
            ("basis_date".to_string(), Value::Null),
        ]);
        db::upsert_row(
            &st_nt.db,
            "nt_history_cost",
            &old_cost,
            &["ts_code", "holder_name"],
        )
        .await
        .unwrap();
        assert!(super::super::super::nationaltm::history_trace::needs_basis_upgrade(&st_nt).await);
        let hr = super::super::super::nationaltm::history_trace::run_history_trace(
            &st_nt,
            "incremental",
        )
        .await
        .unwrap();
        assert_eq!(hr["processed"], 1);
        assert!(!super::super::super::nationaltm::history_trace::needs_basis_upgrade(&st_nt).await);
        assert_eq!(
            db::fetch_scalar_str(
                &st_nt.db,
                "SELECT basis_date FROM nt_history_cost WHERE ts_code = ? AND holder_name = ?",
                &[DbVal::text("600000.SH"), DbVal::text("测试机构")]
            )
            .await
            .unwrap()
            .as_deref(),
            Some("20240103")
        );
        let new_cost = db::fetch_scalar_f64(
            &st_nt.db,
            "SELECT hist_cost FROM nt_history_cost WHERE ts_code = ? AND holder_name = ?",
            &[DbVal::text("600000.SH"), DbVal::text("测试机构")],
        )
        .await
        .unwrap()
        .unwrap_or(0.0);
        assert!(
            new_cost > 0.0,
            "new hist_cost should be positive, got {new_cost}"
        );

        // 状态机辅助函数：status 结构字段齐全
        let s = status();
        for k in [
            "running", "stage", "done", "total", "failed", "dropped", "message",
        ] {
            assert!(s.get(k).is_some(), "missing status key {k}");
        }
        server.abort();
    }

    #[tokio::test]
    async fn ensure_and_start_noop_and_run_all_state_transitions() {
        let _env_guard = ENV_LOCK.lock().await;
        let mock_cfg = Arc::new(MockCfg::default());
        let app = Router::new()
            .route("/fqkline", get(kline_handler))
            .route("/ntkline", get(nt_kline_handler))
            .route("/company/{*rest}", get(sina_factor_handler))
            .route("/history", get(history_handler))
            .with_state(mock_cfg.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://{addr}");
        std::env::set_var("TENCENT_KLINE_URL", format!("{base}/fqkline"));
        std::env::set_var("EASTMONEY_KLINE_URL", format!("{base}/ntkline"));
        std::env::set_var(
            "SINA_FACTOR_URL",
            format!("{base}/company/{{sym}}/{{kind}}.js"),
        );
        std::env::set_var("EASTMONEY_HISTORY_URL", format!("{base}/history"));
        std::env::set_var("EASTMONEY_FACTOR_URL", format!("{base}/emfactor"));
        std::env::set_var("PRICE_MIGRATE_RETRY_SEC", "0");

        // 1) 无存量：ensure_and_start 返回 false，状态保持 idle（不误报 done）
        crate::store::clear_price_mode_cache();
        let st_idle = new_state("auto-idle").await;
        set_state(|g| *g = MigState::default());
        assert!(!ensure_and_start(&st_idle).await);
        let s = status();
        assert_eq!(s["running"], false);
        assert_eq!(s["stage"], "idle");

        // 2) 仅国家队日K存量：run_all 跳过 daily_kline，直接 nt_market_data → nt_analysis
        crate::store::clear_price_mode_cache();
        let st_nt = new_state("auto-nt").await;
        db::set_meta(&st_nt.db, "kline_price_mode", "raw")
            .await
            .unwrap();
        db::set_meta(&st_nt.db, "nt_kline_price_mode", "legacy_qfq")
            .await
            .unwrap();
        set_state(|g| *g = MigState::default());
        assert!(run_all(&st_nt).await);
        let s = status();
        assert_eq!(s["stage"], "nt_analysis");
        assert_eq!(
            db::get_meta(&st_nt.db, "nt_kline_price_mode")
                .await
                .unwrap()
                .as_deref(),
            Some("raw")
        );
        assert_eq!(s["running"], false);

        // 3) daily + nt 存量：ensure_and_start 置 running/stage 并后台跑完 → done
        crate::store::clear_price_mode_cache();
        let st_all = new_state("auto-all").await;
        seed_daily(&st_all, &["600000".to_string()]).await;
        let old_nt: Vec<crate::db::RowMap> = vec![crate::db::RowMap::from_iter([
            ("ts_code".to_string(), json!("600000.SH")),
            ("trade_date".to_string(), json!("20240102")),
            ("open".to_string(), json!(88.0)),
            ("close".to_string(), json!(88.0)),
            ("high".to_string(), json!(88.0)),
            ("low".to_string(), json!(88.0)),
            ("volume".to_string(), json!(1.0)),
            ("amount".to_string(), json!(1.0)),
        ])];
        db::upsert_many(
            &st_all.db,
            "nt_market_data",
            &old_nt,
            &["ts_code", "trade_date"],
        )
        .await
        .unwrap();
        db::set_meta(&st_all.db, "nt_kline_price_mode", "legacy_qfq")
            .await
            .unwrap();
        set_state(|g| *g = MigState::default());
        assert!(ensure_and_start(&st_all).await);
        let s0 = status();
        assert_eq!(s0["running"], true);
        assert_eq!(s0["stage"], "daily_kline");
        let mut final_status = s0;
        for _ in 0..200 {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            final_status = status();
            if final_status["running"] == false {
                break;
            }
        }
        assert_eq!(final_status["running"], false);
        assert_eq!(final_status["stage"], "done");
        assert_eq!(final_status["message"], "价格口径已全部切换为不复权原始价");
        assert_eq!(
            crate::store::kline_price_mode(&st_all.db).await.unwrap(),
            "raw"
        );
        assert_eq!(
            db::get_meta(&st_all.db, "nt_kline_price_mode")
                .await
                .unwrap()
                .as_deref(),
            Some("raw")
        );
        assert_eq!(
            db::fetch_scalar_f64(
                &st_all.db,
                "SELECT close FROM daily_kline WHERE code = ? AND date = ?",
                &[DbVal::text("600000"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(10.5)
        );
        assert_eq!(
            db::fetch_scalar_f64(
                &st_all.db,
                "SELECT close FROM nt_market_data WHERE ts_code = ? AND trade_date = ?",
                &[DbVal::text("600000.SH"), DbVal::text("20240102")]
            )
            .await
            .unwrap(),
            Some(10.5)
        );
        // 再调用无存量返回 false
        assert!(!ensure_and_start(&st_all).await);
        server.abort();
    }
}
