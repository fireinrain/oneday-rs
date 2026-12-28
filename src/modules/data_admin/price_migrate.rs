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
}
