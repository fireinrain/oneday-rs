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
pub fn ensure_and_start(state: &AppState) -> bool {
    {
        let g = state_lock().lock().unwrap_or_else(|e| e.into_inner());
        if g.running {
            return false;
        }
    }
    let st = state.clone();
    let started = tokio::runtime::Handle::try_current().is_ok();
    if !started {
        return false;
    }
    tokio::spawn(async move {
        super::super::nationaltm::init_nt_kline_mode(&st).await;
        let need_daily = crate::store::kline_price_mode(&st.db)
            .await
            .map(|m| m != "raw")
            .unwrap_or(false);
        let need_nt = super::super::nationaltm::nt_kline_mode(&st).await != "raw";
        let need_hist = super::super::nationaltm::history_trace::needs_basis_upgrade(&st).await;
        if !need_daily && !need_nt && !need_hist {
            return;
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
            g.message =
                "服务启动检测到旧价格口径/历史成本存量，正在自动升级（无需手动操作）".into();
        });
        tracing::info!("检测到旧口径存量（daily={need_daily} nt={need_nt} nt_history={need_hist}），启动后台自动升级");
        let ok = run_all(&st).await;
        set_state(|g| {
            g.running = false;
            if ok {
                g.stage = "done".into();
                g.message = "价格口径已全部切换为不复权原始价".into();
            } else {
                g.stage = "error".into();
                g.message = "自动迁移异常，详情见日志（重启后会继续）".into();
            }
        });
    });
    true
}

async fn run_all(state: &AppState) -> bool {
    let daily = run_daily(state).await;
    if !daily {
        return false;
    }
    let nt = run_nt(state).await;
    if !nt {
        return false;
    }
    if super::super::nationaltm::history_trace::needs_basis_upgrade(state).await {
        set_state(|g| {
            g.stage = "nt_history".into();
            g.message = "旧版国家队历史成本缺少复权基准日，正在按新算法自动重算".into();
        });
        if let Err(e) =
            super::super::nationaltm::history_trace::run_history_trace(state, "incremental").await
        {
            tracing::warn!(
                "自动迁移：重算国家队历史成本失败：{}",
                e.message().chars().take(200).collect::<String>()
            );
            return true;
        }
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
        set_state(|g| g.message = "国家队历史成本已按复权基准日重算完成".into());
    }
    true
}

async fn run_daily(state: &AppState) -> bool {
    loop {
        let res = migrate_daily_round(state, Some(3)).await;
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
            return true;
        }
        tracing::warn!(
            "自动迁移：daily_kline 仍有 {remaining} 只未完成，{} 秒后重试",
            retry_sec()
        );
        tokio::time::sleep(std::time::Duration::from_secs(retry_sec())).await;
    }
}

async fn run_nt(state: &AppState) -> bool {
    loop {
        let res = migrate_nt_round(state, Some(3)).await;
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
            if status == "migrated" {
                set_state(|g| {
                    g.stage = "nt_analysis".into();
                    g.message = "国家队日K迁移完成，正在重算分析引擎".into();
                });
                let _ = super::super::nationaltm::engine::run_analysis(state).await;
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
        let got = match crate::store::fetch_kline_tx_rows(&state.http, code, s, e).await {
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
    if let Err(e) = db::execute(
        &state.db,
        "DELETE FROM daily_kline WHERE code = ?",
        &[DbVal::text(code)],
    )
    .await
    {
        return (false, format!("删除旧日线失败: {}", e.message()), 0);
    }
    if let Err(e) = db::upsert_many(&state.db, "daily_kline", &new_rows, &["code", "date"]).await {
        return (false, format!("写入新日线失败: {}", e.message()), 0);
    }
    (true, String::new(), new_rows.len())
}

pub async fn migrate_daily_round(state: &AppState, drop_failed_after: Option<i64>) -> Value {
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
    let universe: Vec<String> = codes_rows
        .into_iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    if mode == "raw" {
        return json!({"status": "already_raw", "mode": mode, "codes": universe.len(), "message": "daily_kline 已是原始价口径，无需迁移"});
    }
    let mut pending = Vec::new();
    for c in &universe {
        if marker(&state.db, "mkraw:done:", c).await.as_deref() != Some("1") {
            pending.push(c.clone());
        }
    }
    let _ = crate::store::set_kline_price_mode(&state.db, "migrating").await;
    let mut processed = 0i64;
    let mut ok_n = 0i64;
    let mut failed_n = 0i64;
    let mut total_rows = 0usize;
    let mut failures: Vec<Value> = Vec::new();
    for code in &pending {
        let (ok, msg, nrows) = migrate_daily_code(state, code).await;
        processed += 1;
        if ok {
            ok_n += 1;
            total_rows += nrows;
            let _ = db::set_meta(&state.db, &format!("mkraw:done:{code}"), "1").await;
            if marker(&state.db, "mkraw:fail:", code)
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
            let prev = parse_failn(marker(&state.db, "mkraw:failn:", code).await);
            let _ = db::set_meta(
                &state.db,
                &format!("mkraw:failn:{code}"),
                &(prev + 1).to_string(),
            )
            .await;
            tracing::warn!("迁移失败 {code}: {short}");
        }
    }
    let mut remaining: Vec<String> = Vec::new();
    for c in &universe {
        if marker(&state.db, "mkraw:done:", c).await.as_deref() != Some("1") {
            remaining.push(c.clone());
        }
    }
    let mut dropped: Vec<String> = Vec::new();
    if let Some(thr) = drop_failed_after {
        let thr = thr.max(1);
        let total_n = universe.len();
        let done_n = total_n.saturating_sub(remaining.len());
        let allow_drop = total_n <= 10 || (done_n as f64) >= 0.8 * total_n as f64;
        if !allow_drop {
            let any_fail = {
                let mut f = false;
                for c in &remaining {
                    if marker(&state.db, "mkraw:fail:", c)
                        .await
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                    {
                        f = true;
                        break;
                    }
                }
                f
            };
            if any_fail {
                tracing::error!("自动迁移大面积失败（已完成 {done_n}/{total_n}），暂不自动丢弃失败票，等待下轮重试");
            }
        }
        if allow_drop {
            let mut to_drop = Vec::new();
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
            remaining.retain(|c| !dropped.contains(c));
        }
    }
    let base = json!({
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
        let mut v = base;
        if let Some(m) = v.as_object_mut() {
            m.insert("status".into(), json!("partial"));
            m.insert("mode".into(), json!("migrating"));
            m.insert(
                "message".into(),
                json!(format!(
                    "仍有 {} 只股票未完成迁移（保持 migrating，重跑会从断点继续）",
                    remaining.len()
                )),
            );
        }
        return v;
    }
    let _ = crate::store::set_kline_price_mode(&state.db, "raw").await;
    let _ = crate::store::delete_meta_prefix(&state.db, "mkraw:").await;
    let _ = db::refresh_kline_year_stat(&state.db).await;
    let mut v = base;
    if let Some(m) = v.as_object_mut() {
        m.insert("status".into(), json!("migrated"));
        m.insert("mode".into(), json!("raw"));
        m.insert(
            "message".into(),
            json!("迁移完成：daily_kline 已切换为原始不复权价口径"),
        );
    }
    v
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
    if let Err(e) = db::execute(
        &state.db,
        "DELETE FROM nt_market_data WHERE ts_code = ?",
        &[DbVal::text(code)],
    )
    .await
    {
        return (false, format!("删除旧日K失败: {}", e.message()), 0);
    }
    if let Err(e) = db::upsert_many(
        &state.db,
        "nt_market_data",
        &rows,
        &["ts_code", "trade_date"],
    )
    .await
    {
        return (false, format!("写入新日K失败: {}", e.message()), 0);
    }
    let code6 = code.split('.').next().unwrap_or(code);
    if let Err(e) = crate::factor::sync_adj_factor(&state.http, &state.db, code6, true).await {
        tracing::warn!("国家队日K迁移同步因子失败 {code}: {}", e.message());
    }
    (true, String::new(), rows.len())
}

pub async fn migrate_nt_round(state: &AppState, drop_failed_after: Option<i64>) -> Value {
    let mode = super::super::nationaltm::nt_kline_mode(state).await;
    let rows = db::fetch_all(
        &state.db,
        "SELECT DISTINCT ts_code FROM nt_market_data ORDER BY ts_code",
        &[],
    )
    .await
    .unwrap_or_default();
    let targets: Vec<String> = rows
        .into_iter()
        .filter_map(|r| r.get("ts_code").and_then(Value::as_str).map(str::to_string))
        .collect();
    if mode == "raw" {
        return json!({"status": "already_raw", "mode": mode, "targets": targets.len(), "remaining": 0, "dropped": 0, "ok": 0, "failed": 0});
    }
    let mut pending = Vec::new();
    for c in &targets {
        if marker(&state.db, "ntmkraw:done:", c).await.as_deref() != Some("1") {
            pending.push(c.clone());
        }
    }
    if !pending.is_empty() {
        let _ = db::set_meta(&state.db, "nt_kline_price_mode", "migrating").await;
    }
    let mut ok_n = 0i64;
    let mut failed_n = 0i64;
    let mut failures: Vec<Value> = Vec::new();
    for code in &pending {
        let (ok, msg, _n) = migrate_nt_code(state, code).await;
        if ok {
            ok_n += 1;
            let _ = db::set_meta(&state.db, &format!("ntmkraw:done:{code}"), "1").await;
            if marker(&state.db, "ntmkraw:fail:", code)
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
            let prev = parse_failn(marker(&state.db, "ntmkraw:failn:", code).await);
            let _ = db::set_meta(
                &state.db,
                &format!("ntmkraw:failn:{code}"),
                &(prev + 1).to_string(),
            )
            .await;
        }
    }
    let mut remaining: Vec<String> = Vec::new();
    for c in &targets {
        if marker(&state.db, "ntmkraw:done:", c).await.as_deref() != Some("1") {
            remaining.push(c.clone());
        }
    }
    let mut dropped: Vec<String> = Vec::new();
    if let Some(thr) = drop_failed_after {
        let thr = thr.max(1);
        let total_n = targets.len();
        let done_n = total_n.saturating_sub(remaining.len());
        let allow_drop = total_n <= 10 || (done_n as f64) >= 0.8 * total_n as f64;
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
            remaining.retain(|c| !dropped.contains(c));
        }
    }
    let base = json!({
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
        let mut v = base;
        if let Some(m) = v.as_object_mut() {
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
        return v;
    }
    let _ = db::set_meta(&state.db, "nt_kline_price_mode", "raw").await;
    let _ = crate::store::delete_meta_prefix(&state.db, "ntmkraw:").await;
    let mut v = base;
    if let Some(m) = v.as_object_mut() {
        m.insert("status".into(), json!("migrated"));
        m.insert("mode".into(), json!("raw"));
        m.insert("message".into(), json!("国家队日K已切换为不复权原始价口径"));
    }
    v
}

/// 供 CLI/测试清理使用：已迁移标记。
#[allow(dead_code)]
pub async fn reset_markers(pool: &sqlx::AnyPool) {
    let _ = crate::store::delete_meta_prefix(pool, "mkraw:").await;
    let _ = crate::store::delete_meta_prefix(pool, "ntmkraw:").await;
}
