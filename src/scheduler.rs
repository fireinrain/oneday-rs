//! 后台调度器（对齐 `app/scheduler.py` 的 9 个后台循环）。
//!
//! 集合竞价采集（09:26~09:29/20s）、热榜快照采集与每日清理、竞价快照每日清理、
//! 可转债凌晨补扫（01:00 后）、按年回补（meta 开关轮询）、国家队每日同步、
//! 代理池刷新、收盘日更、盘前复权因子刷新、问财策略订阅。
use std::collections::HashMap;
use std::time::Duration;

use chrono::Timelike;

use serde_json::Value;

use crate::db::{get_fetch_meta, set_fetch_meta};
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

/// 启动全部后台循环（幂等：每个循环一个 tokio 任务）。
pub fn start_all(state: AppState) {
    tokio::spawn(auction_loop(state.clone()));
    tokio::spawn(auction_validation_loop(state.clone()));
    tokio::spawn(hot_rank_loop(state.clone()));
    tokio::spawn(cb_rescan_loop(state.clone()));
    tokio::spawn(backfill_loop(state.clone()));
    tokio::spawn(nt_sync_loop(state.clone()));
    tokio::spawn(proxy_loop(state.clone()));
    tokio::spawn(daily_loop(state.clone()));
    tokio::spawn(preopen_factor_loop(state.clone()));
    tokio::spawn(wencai_loop(state.clone()));
}

async fn active_factor_codes(state: &AppState) -> Vec<String> {
    let mut codes = std::collections::BTreeSet::new();
    if let Ok(rows) = crate::db::fetch_all(&state.db, "SELECT code FROM watchlist", &[]).await {
        for r in rows {
            if let Some(c) = r.get("code").and_then(Value::as_str) {
                if !c.is_empty() && !crate::codes::is_bj_code(c) {
                    codes.insert(c.to_string());
                }
            }
        }
    }
    if let Ok(rows) = crate::db::fetch_all(
        &state.db,
        "SELECT code, status FROM track_pool WHERE status IN ('watching','pulling_back','ready','entered')",
        &[],
    )
    .await
    {
        for r in rows {
            if let Some(c) = r.get("code").and_then(Value::as_str) {
                if !c.is_empty() && !crate::codes::is_bj_code(c) {
                    codes.insert(c.to_string());
                }
            }
        }
    }
    if let Ok(rows) = crate::db::fetch_all(&state.db, "SELECT p.code FROM portfolio_position p JOIN portfolio pf ON p.portfolio_id = pf.id WHERE pf.status = 'active'", &[]).await {
        for r in rows { if let Some(c) = r.get("code").and_then(Value::as_str) { if !c.is_empty() && !crate::codes::is_bj_code(c) { codes.insert(c.to_string()); } } }
    }
    if let Ok(dates) = crate::store::trading_dates(&state.db).await {
        if let Some(last) = dates.last() {
            for table in ["limit_up_pool", "break_pool"] {
                if let Ok(rows) = crate::db::fetch_all(
                    &state.db,
                    &format!("SELECT code FROM {table} WHERE date = ?"),
                    &[crate::db::DbVal::text(last)],
                )
                .await
                {
                    for r in rows {
                        if let Some(c) = r.get("code").and_then(|v| v.as_str()) {
                            if !c.is_empty() && !crate::codes::is_bj_code(c) {
                                codes.insert(c.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    codes.into_iter().collect()
}

async fn refresh_active_factors(state: &AppState) -> usize {
    let codes = active_factor_codes(state).await;
    if codes.is_empty() {
        return 0;
    }
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    let mut handles = Vec::new();
    for c in codes {
        let st = state.clone();
        let sem = sem.clone();
        handles.push(tokio::spawn(async move {
            let _p = sem.acquire().await.ok();
            crate::factor::sync_adj_factor(&st.http, &st.db, &c, false)
                .await
                .unwrap_or(false)
        }));
    }
    let mut ok = 0;
    for h in handles {
        if h.await.unwrap_or(false) {
            ok += 1;
        }
    }
    ok
}

async fn preopen_factor_loop(state: AppState) {
    let mut done_date = String::new();
    loop {
        let now = crate::time::now_cn();
        let today = now.format("%Y%m%d").to_string();
        let weekday = chrono::Datelike::weekday(&now).num_days_from_monday();
        if today != done_date && weekday < 5 && (now.hour(), now.minute()) >= (9, 15) {
            let is_open = crate::store::is_trading_day(&state.db, &today)
                .await
                .ok()
                .flatten();
            if is_open == Some(true)
                && get_fetch_meta(&state.db, &today, "factor_preopen")
                    .await
                    .ok()
                    .flatten()
                    .is_none()
            {
                let ok = refresh_active_factors(&state).await;
                let _ = set_fetch_meta(&state.db, &today, "factor_preopen").await;
                tracing::info!("盘前复权因子刷新完成 {today}：{ok} 只");
            }
            done_date = today;
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// 触发历史验证后台计算（采集后 / 收盘日更后 / 定时巡检兜底）。
pub async fn trigger_auction_validation(state: &AppState, reason: &str) {
    match crate::modules::auction::validation::schedule_validation_job(state, 120, reason, false)
        .await
    {
        Ok(v) => {
            if v.get("started").and_then(Value::as_bool) == Some(true) {
                tracing::info!("auction: 历史验证后台计算已触发（{reason}）");
            }
        }
        Err(e) => tracing::warn!("auction: 触发历史验证后台计算失败（{reason}）：{e}"),
    }
}

/// 竞价历史验证定时巡检：迁移中不跑，口径切到 raw 后按缓存过期自动后台重算。
async fn auction_validation_loop(state: AppState) {
    loop {
        let running = crate::modules::data_admin::price_migrate::is_running();
        let mode = crate::store::kline_price_mode(&state.db)
            .await
            .unwrap_or_default();
        if !running && mode == "raw" {
            trigger_auction_validation(&state, "scheduler").await;
        }
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}

async fn wencai_loop(state: AppState) {
    loop {
        let now = crate::time::now_cn();
        let wd = chrono::Datelike::weekday(&now).num_days_from_monday();
        let hm = now.format("%H%M").to_string();
        if wd < 5 && hm.as_str() >= "1540" && hm.as_str() <= "2355" {
            crate::modules::wencai::service::run_due_subscriptions(&state).await;
        }
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}

/// 代理池刷新（对齐 `scheduler._proxy_loop`）：每 30 分钟检查一次，
/// 距上次刷新超过 6 小时就重拉 cn 节点。
async fn proxy_loop(state: AppState) {
    loop {
        let stale = {
            let ts = crate::proxy_pool::last_refresh_ts();
            ts == 0.0
                || (crate::time::now_cn().timestamp() as f64 - ts)
                    > crate::proxy_pool::REFRESH_INTERVAL_SECS
        };
        if stale {
            let n = crate::proxy_pool::refresh_proxies(&state.http, &state.cache, true).await;
            tracing::info!("proxy: socks5 cn 节点刷新完成：{n} 个");
        }
        tokio::time::sleep(Duration::from_secs(1800)).await;
    }
}

/// 国家队持仓每日增量同步（对齐 `scheduler._nt_sync_loop`）：
/// 北京时 02:00~02:05 之间触发，meta `fetch:nt_daily_sync:<date>` 保证一天一次。
async fn nt_sync_loop(state: AppState) {
    loop {
        let now = crate::time::now_cn();
        let hm = (now.hour(), now.minute());
        if ((2, 0)..=(2, 5)).contains(&hm) {
            let today = now.format("%Y%m%d").to_string();
            let done = get_fetch_meta(&state.db, &today, "nt_daily_sync")
                .await
                .ok()
                .flatten()
                .is_some();
            if !done {
                let running = crate::modules::data_admin::price_migrate::is_running();
                let mode = crate::modules::nationaltm::nt_kline_mode(&state).await;
                if running || mode != "raw" {
                    tracing::info!("nt_sync: {today} 暂缓（价格口径迁移进行中）");
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    continue;
                }
                match crate::modules::nationaltm::fetch::sync_incremental(&state).await {
                    Ok(r) => {
                        if r.get("skipped").and_then(|v| v.as_bool()) == Some(true) {
                            tracing::info!("nt_sync: {today} 跳过（无持仓股票）");
                        } else {
                            tracing::info!(
                                "nt_sync: {today} 完成 kline={} fund={} total={}",
                                r["kline_ok"],
                                r["fund_ok"],
                                r["total_codes"]
                            );
                        }
                        let _ = set_fetch_meta(&state.db, &today, "nt_daily_sync").await;
                    }
                    Err(e) => tracing::warn!(
                        "nt_sync: {today} 同步失败：{}",
                        e.message().chars().take(200).collect::<String>()
                    ),
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// 日更循环：交易日 15:25（北京）后执行；失败当天 15 分钟一次最多重试 3 次（只补秒级组）。
async fn daily_loop(state: AppState) {
    use chrono::TimeZone;
    let mut attempts = 0;
    loop {
        let now = crate::time::now_cn();
        let today = now.format("%Y%m%d").to_string();
        let trading = store::is_trading_day(&state.db, &today)
            .await
            .ok()
            .flatten();
        if trading != Some(false) && (now.hour(), now.minute()) >= (15, 25) {
            if crate::modules::data_admin::price_migrate::is_running() {
                tracing::info!("daily: 自动价格迁移进行中，{today} 日更暂缓 300 秒后再试");
                tokio::time::sleep(Duration::from_secs(300)).await;
                continue;
            }
            let mut status = match run_daily(&state, false).await {
                Ok(v) => v.as_str().unwrap_or("retry").to_string(),
                Err(e) => {
                    tracing::warn!("daily: 任务异常：{e}");
                    "retry".to_string()
                }
            };
            while status == "retry" && attempts < 3 {
                attempts += 1;
                tracing::info!("daily: 15 分钟后第 {attempts} 次重试（上限 3 次）");
                tokio::time::sleep(Duration::from_secs(900)).await;
                let retoday = crate::time::now_cn().format("%Y%m%d").to_string();
                let has_marker = get_fetch_meta(&state.db, &retoday, "daily")
                    .await
                    .ok()
                    .flatten()
                    .is_some();
                if !has_marker {
                    status = match run_daily(&state, false).await {
                        Ok(v) => v.as_str().unwrap_or("retry").to_string(),
                        Err(e) => {
                            tracing::warn!("daily: 重试异常：{e}");
                            "retry".to_string()
                        }
                    };
                    if status == "skipped" {
                        break;
                    }
                } else {
                    status = match run_light_only(&state).await {
                        Ok(v) if v.as_array().map(|a| a.is_empty()).unwrap_or(false) => {
                            "done".to_string()
                        }
                        _ => "retry".to_string(),
                    };
                }
            }
            if status == "retry" {
                tracing::error!("daily: 今日已重试 {attempts} 次仍失败，等次日增量补齐");
            } else if status == "done" {
                trigger_auction_validation(&state, "daily").await;
            }
            attempts = 0;
            // 睡到次日 15:25:10
            let now_after = crate::time::now_cn();
            let next_day = now_after.date_naive() + chrono::Duration::days(1);
            let next = next_day
                .and_hms_opt(15, 25, 10)
                .and_then(|n| crate::time::cn_tz().from_local_datetime(&n).single());
            let secs = next
                .map(|n| (n - now_after).num_seconds().max(30))
                .unwrap_or(86400);
            tokio::time::sleep(Duration::from_secs(secs as u64)).await;
        } else {
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    }
}

/// 集合竞价快照：交易日 09:26~09:29 每 20s 检查一次。
async fn auction_loop(state: AppState) {
    loop {
        let now = crate::time::now_cn();
        let hhmm = now.format("%H%M").to_string();
        if ("0926"..="0929").contains(&hhmm.as_str()) {
            let today = now.format("%Y%m%d").to_string();
            let trading = store::is_trading_day(&state.db, &today)
                .await
                .ok()
                .flatten();
            let done = get_fetch_meta(&state.db, &today, "call_auction")
                .await
                .ok()
                .flatten()
                .is_some();
            // 日历没覆盖时（None）仍尝试：行情时间戳会挡掉非交易日的旧数据。
            if trading != Some(false) && !done {
                match crate::modules::auction::scheduled_capture(&state).await {
                    Ok(r) => tracing::info!(
                        "auction: {today} 快照 status={} count={}",
                        r.get("status").unwrap_or(&serde_json::Value::Null),
                        r.get("count").unwrap_or(&serde_json::Value::Null)
                    ),
                    Err(e) => tracing::warn!("auction: 循环异常：{e}"),
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(20)).await;
    }
}

/// 热榜循环：09:55~22:30 每 25 分钟一档。
/// 当前已接入竞价快照的每日清理；热榜快照采集/清理待 hot_rank 模块迁移后补齐。
async fn hot_rank_loop(state: AppState) {
    loop {
        let now = crate::time::now_cn();
        let hm = (now.hour(), now.minute());
        if ((9, 55)..=(22, 30)).contains(&hm) && now.minute() % 25 < 3 {
            let today = now.format("%Y%m%d").to_string();
            // 热榜快照保留 N 天：每自然日清一次（与采集成败无关）
            if get_fetch_meta(&state.db, &today, "hot_rank_prune")
                .await
                .ok()
                .flatten()
                .is_none()
            {
                match crate::modules::hot_rank::store::prune(
                    &state,
                    state.config.hot_rank_keep_days,
                    false,
                )
                .await
                {
                    Ok(r) => {
                        let _ = set_fetch_meta(&state.db, &today, "hot_rank_prune").await;
                        tracing::info!(
                            "hot_rank: 快照清理 保留{}天 早于{} 删除 {} 行",
                            r["keep_days"],
                            r["cutoff"],
                            r["deleted"]
                        );
                    }
                    Err(e) => tracing::warn!("hot_rank: 快照清理失败：{e}"),
                }
            }
            let pruned = get_fetch_meta(&state.db, &today, "call_auction_prune")
                .await
                .ok()
                .flatten()
                .is_some();
            if !pruned {
                match crate::modules::auction::scheduled_prune(&state).await {
                    Ok(n) => {
                        let _ = set_fetch_meta(&state.db, &today, "call_auction_prune").await;
                        tracing::info!("auction: {today} 快照清理完成 删除 {n} 行");
                    }
                    Err(e) => tracing::warn!("auction: {today} 快照清理失败：{e}"),
                }
            }
            // 该 25 分钟档已记录则跳过
            let ts = crate::modules::hot_rank::rank::snapshot_ts();
            let times = crate::modules::hot_rank::store::snapshot_times(&state)
                .await
                .unwrap_or_default();
            if times.contains(&ts) {
                tokio::time::sleep(Duration::from_secs(60)).await;
                continue;
            }
            let res = crate::modules::hot_rank::rank::capture_snapshot(&state, 12).await;
            tracing::info!(
                "hot_rank: {} 快照 ths={} dfcf={} tgb={}",
                res["ts"],
                res["ths"],
                res["dfcf"],
                res["tgb"]
            );
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

/// 可转债凌晨补扫：01:00 后对最近一个「已收盘」的交易日重扫，每个交易日最多 3 次。
async fn cb_rescan_loop(state: AppState) {
    let mut attempts: HashMap<String, i64> = HashMap::new();
    loop {
        let now = crate::time::now_cn();
        if (now.hour(), now.minute()) >= (1, 0) {
            let today = now.format("%Y%m%d").to_string();
            let recent = store::recent_trading_days(&state.db, &today, 2)
                .await
                .unwrap_or_default();
            let target = recent.into_iter().find(|d| d.as_str() < today.as_str());
            if let Some(target) = target {
                let n = attempts.get(&target).copied().unwrap_or(0);
                let done = get_fetch_meta(&state.db, &target, "cb_volume_rescan")
                    .await
                    .ok()
                    .flatten()
                    .is_some();
                if !done && n < 3 {
                    match crate::modules::watch::cb_fetcher::rescan(&state, 45).await {
                        Ok(r) if r.get("detected").and_then(Value::as_i64).unwrap_or(0) > 0 => {
                            state.cache.invalidate_prefix("api:cb_volume").await;
                            let _ = set_fetch_meta(&state.db, &target, "cb_volume_rescan").await;
                            tracing::info!(
                                "cb_rescan: {target} 补扫完成 命中 {} 日 写入 {}",
                                r.get("detected").unwrap_or(&serde_json::Value::Null),
                                r.get("saved").unwrap_or(&serde_json::Value::Null)
                            );
                        }
                        Ok(_) => {
                            *attempts.entry(target.clone()).or_insert(0) += 1;
                            tracing::warn!(
                                "cb_rescan: {target} 补扫失败({}/3)：重扫命中 0 日（上游可能不可用）",
                                attempts.get(&target).copied().unwrap_or(0)
                            );
                        }
                        Err(e) => {
                            *attempts.entry(target.clone()).or_insert(0) += 1;
                            tracing::warn!(
                                "cb_rescan: {target} 补扫失败({}/3)：{e}",
                                attempts.get(&target).copied().unwrap_or(0)
                            );
                        }
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}

/// K 线按年回补：每 5s 轮询 meta 开关 `history_backfill`，随开随关。
async fn backfill_loop(state: AppState) {
    use crate::db::{get_meta, set_meta};
    use crate::modules::data_admin::backfill;
    loop {
        let on = get_meta(&state.db, "history_backfill")
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        if !on {
            backfill::kill();
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        let now = crate::time::now_cn();
        let today = now.format("%Y%m%d").to_string();
        let now_year: i32 = now.format("%Y").to_string().parse().unwrap_or(2026);
        let force = get_meta(&state.db, "history_backfill_force")
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        let fr = get_meta(&state.db, "history_backfill_from")
            .await
            .ok()
            .flatten()
            .and_then(|x| x.parse::<i32>().ok())
            .unwrap_or(backfill::BF_YEAR_FROM)
            .max(backfill::BF_YEAR_FROM);
        let to = get_meta(&state.db, "history_backfill_to")
            .await
            .ok()
            .flatten()
            .and_then(|x| x.parse::<i32>().ok())
            .unwrap_or(now_year);
        let years: Vec<i32> = (fr..=to).collect();
        for y in &years {
            let exists = crate::store::calendar_year_exists(&state.db, *y)
                .await
                .unwrap_or(false);
            if !exists {
                if let Err(e) = crate::calendar::fetch_and_save_calendar_year(&state, *y).await {
                    tracing::warn!("backfill: {y} 交易日历拉取失败：{e}");
                }
            }
        }
        let todo = backfill::pending_years(&state, &years, force)
            .await
            .unwrap_or_default();
        if todo.is_empty() {
            let _ = set_meta(&state.db, "history_backfill", "0").await;
            let _ = set_meta(&state.db, "history_backfill_force", "0").await;
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        tracing::info!(
            "backfill: 检测到 {}/{} 个年份待补全，正序依次回补：{:?}",
            todo.len(),
            years.len(),
            todo
        );
        for y in todo {
            match backfill::backfill_year(&state, y, &today, force).await {
                Ok(r) => {
                    tracing::info!(
                        "backfill: {y} 完成 fetched={} cached={} failed={} cancelled={}",
                        r["fetched"],
                        r["cached"],
                        r["failed"],
                        r["cancelled"]
                    );
                    if r["cancelled"].as_bool().unwrap_or(false) {
                        break;
                    }
                }
                Err(e) => tracing::warn!("backfill: {y} 回补异常：{e}"),
            }
        }
        let _ = set_meta(&state.db, "history_backfill", "0").await;
        let _ = set_meta(&state.db, "history_backfill_force", "0").await;
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// 手工补跑当日日更全流程（`force=true` 跳过已完成门禁）。
/// 返回 `"done" | "skipped" | "retry"`。
pub async fn run_daily(state: &AppState, force: bool) -> AppResult<Value> {
    let today = crate::time::today_ymd();
    if !force
        && get_fetch_meta(&state.db, &today, "daily")
            .await
            .ok()
            .flatten()
            .is_some()
    {
        return Ok(serde_json::json!("done"));
    }
    tracing::info!("daily: 开始 {today}");
    let gate = crate::modules::data_admin::fetcher::ensure_pool_date(state, &today).await;
    let gate = match gate {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("daily: 池抓取失败：{e}");
            return Ok(serde_json::json!("retry"));
        }
    };
    if gate.get("trading_day").and_then(Value::as_bool) == Some(false) {
        tracing::info!("daily: {today} 非交易日，跳过");
        return Ok(serde_json::json!("skipped"));
    }

    let light_failed = run_light_steps(state, &today).await;
    let mut failed: Vec<String> = light_failed.clone();

    // 当日池 + 快照 + 游戏 + 组合持仓涉及的日线增量
    let mut codes: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for pool in ["limit_up", "break", "limit_down"] {
        for x in store::get_pool(&state.db, pool, &today, &today)
            .await
            .unwrap_or_default()
        {
            if let Some(c) = x.get("code").and_then(Value::as_str) {
                codes.insert(c.to_string());
            }
        }
    }
    for x in store::get_snapshot(&state.db, &today)
        .await
        .unwrap_or_default()
    {
        if let Some(c) = x.get("code").and_then(Value::as_str) {
            codes.insert(c.to_string());
        }
    }
    for g in crate::modules::game::store::list_sessions(state, 500, 0)
        .await
        .unwrap_or_default()
    {
        if let Some(c) = g
            .get("code")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            codes.insert(c.to_string());
        }
    }
    for r in crate::db::fetch_all(
        &state.db,
        "SELECT code FROM track_pool WHERE status IN ('watching','pulling_back','ready','entered')",
        &[],
    )
    .await
    .unwrap_or_default()
    {
        if let Some(c) = r
            .get("code")
            .and_then(|v| v.as_str())
            .filter(|c| !c.is_empty())
        {
            codes.insert(c.to_string());
        }
    }
    let portfolios = crate::modules::portfolio::store::list_portfolios(state, 0, 0)
        .await
        .unwrap_or_default();
    for pf in &portfolios {
        if pf.get("status").and_then(Value::as_str) != Some("active") {
            continue;
        }
        let pid = pf.get("id").and_then(Value::as_i64).unwrap_or(0);
        for pos in crate::modules::portfolio::store::get_positions(state, pid)
            .await
            .unwrap_or_default()
        {
            if let Some(c) = pos.get("code").and_then(Value::as_str) {
                codes.insert(c.to_string());
            }
        }
    }
    let start = (crate::time::now_cn().date_naive() - chrono::Duration::days(400))
        .format("%Y%m%d")
        .to_string();
    tracing::info!("daily: 待更新标的 {} 只", codes.len());
    let codes_vec: Vec<String> = codes.into_iter().collect();
    let (done, total) = refresh_klines(state, &codes_vec, &start, &today).await;
    tracing::info!("daily: 日线更新完成 {done}/{total}");

    // 组合持仓现价刷新 + 净值快照
    match refresh_portfolios(state, &today).await {
        Ok(n) => tracing::info!("daily: 已刷新 {n} 个组合持仓净值"),
        Err(e) => {
            tracing::warn!("daily: 组合刷新失败：{e}");
            failed.push("组合刷新".into());
        }
    }

    // 收盘后全市场 K 线增量更新
    let all: Vec<String> = store::get_stock_list(&state.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    let (d2, t2) = refresh_klines(state, &all, &start, &today).await;
    tracing::info!("daily: 全市场日线更新完成 {d2}/{t2}");

    // 涨停跟踪状态流转：必须等当日各标的日线入库后再刷
    match crate::modules::track::engine::refresh_all(
        state,
        crate::modules::track::engine::CATCH_UP_LOOKBACK,
    )
    .await
    {
        Ok(r) => tracing::info!(
            "daily: 涨停跟踪状态流转 updated={} ready={}",
            r["updated"],
            r["ready"]
        ),
        Err(e) => {
            tracing::warn!("daily: 涨停跟踪流转失败：{e}");
            failed.push("涨停跟踪流转".into());
        }
    }

    // 硬删除废票：必须排在 refresh_all 之后（空头判据依赖刚写入的 above_ma5/above_ma10）
    if get_fetch_meta(&state.db, &today, "track_purge")
        .await
        .ok()
        .flatten()
        .is_none()
    {
        match crate::modules::track::repository::purge_track_dead(
            state,
            crate::modules::track::MAX_TRACK_DAYS,
            false,
        )
        .await
        {
            Ok(p) => {
                let _ = set_fetch_meta(&state.db, &today, "track_purge").await;
                if p["deleted"].as_i64().unwrap_or(0) > 0 {
                    tracing::info!("daily: 涨停跟踪清理 硬删除 {} 只", p["deleted"]);
                }
            }
            Err(e) => {
                tracing::warn!("daily: 涨停跟踪清理失败：{e}");
                failed.push("涨停跟踪清理".into());
            }
        }
    }

    // 策略选股次日收益统计：必须在日线/池都更新完之后跑
    match crate::modules::strategy::pick_perf::run_recent(
        state,
        &today,
        crate::modules::strategy::pick_perf::ROLLING_DAYS,
        None,
        false,
        None,
    )
    .await
    {
        Ok(r) => {
            tracing::info!(
                "daily: 选股收益统计 {}~{} 共 {} 日，写入 {} 行/回填 {} 行",
                r["from"],
                r["to"],
                r["days"],
                r["rows"],
                r["filled"]
            );
            let _ = set_fetch_meta(&state.db, &today, "pick_perf").await;
        }
        Err(e) => {
            tracing::warn!(
                "daily: 选股收益统计失败：{}",
                e.message().chars().take(200).collect::<String>()
            );
            failed.push("选股收益统计".into());
        }
    }

    // 孤儿 pending 兜底（更早的 pending 日期没人再看，会变成永久黑洞）
    match crate::modules::strategy::pick_perf::reconcile_orphans(state, "", 5).await {
        Ok(r) => {
            if r.get("dates")
                .and_then(Value::as_array)
                .map(|a| !a.is_empty())
                .unwrap_or(false)
            {
                tracing::info!("daily: 孤儿 pending 兜底 {}", r["dates"]);
            }
            tracing::info!("daily: pending 构成 {}", r["pending"]);
        }
        Err(e) => {
            tracing::warn!(
                "daily: 孤儿 pending 兜底失败：{}",
                e.message().chars().take(200).collect::<String>()
            );
            failed.push("孤儿pending兜底".into());
        }
    }

    if let Err(e) = crate::db::refresh_kline_year_stat(&state.db).await {
        tracing::warn!("daily: 按年汇总重算失败：{e}");
        failed.push("按年汇总重算".into());
    }
    if crate::db::dialect() == crate::db::Dialect::Sqlite {
        match sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .fetch_all(&state.db)
            .await
        {
            Ok(_) => tracing::info!("daily: WAL checkpoint 完成"),
            Err(e) => tracing::warn!("daily: WAL checkpoint 失败：{e}"),
        }
    }
    let _ = crate::modules::data_admin::health::log_health(state).await;

    let _ = set_fetch_meta(&state.db, &today, "daily").await;
    tracing::info!("daily: 完成 {today}");
    Ok(serde_json::json!(if light_failed.is_empty() {
        "done"
    } else {
        "retry"
    }))
}

/// 按「已覆盖日期之后 → end」规划并执行日线增量抓取（4 并发、50 一批）。
async fn refresh_klines(
    state: &AppState,
    codes: &[String],
    start: &str,
    end: &str,
) -> (usize, usize) {
    use futures::StreamExt;
    let mut todo: Vec<(String, String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for code in codes {
        if !seen.insert(code.clone()) {
            continue;
        }
        let last = store::get_kline_last_date(&state.db, code)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        if !last.is_empty() && last.as_str() >= end {
            continue;
        }
        let s = if last.is_empty() {
            start.to_string()
        } else {
            crate::time::next_day(&last)
        };
        todo.push((code.clone(), s, end.to_string()));
    }
    let total = todo.len();
    let mut done = 0usize;
    for batch in todo.chunks_mut(50) {
        let results: Vec<(String, bool)> =
            futures::stream::iter(batch.iter().cloned().map(|(code, s, e)| {
                let st = state.clone();
                async move {
                    let (Some(sd), Some(ed)) =
                        (crate::time::parse_ymd(&s), crate::time::parse_ymd(&e))
                    else {
                        return (code, false);
                    };
                    match store::ensure_kline_tx(
                        &st.http,
                        &st.db,
                        st.ths.as_ref(),
                        Some(&st.config.tdx),
                        &code,
                        sd,
                        ed,
                    )
                    .await
                    {
                        Ok(_) => (code, true),
                        Err(err) => {
                            tracing::warn!(
                                "daily: {code} 日线失败：{}",
                                err.message().chars().take(80).collect::<String>()
                            );
                            (code, false)
                        }
                    }
                }
            }))
            .buffer_unordered(4)
            .collect()
            .await;
        done += results.iter().filter(|(_, ok)| *ok).count();
    }
    (done, total)
}

/// 组合持仓现价刷新 + 净值快照，返回刷新的组合数。
async fn refresh_portfolios(state: &AppState, today: &str) -> AppResult<usize> {
    use crate::modules::portfolio::service as pservice;
    use crate::modules::portfolio::store as pstore;
    let mut refreshed = 0;
    for pf in pstore::list_portfolios(state, 0, 0).await? {
        if pf.get("status").and_then(Value::as_str) != Some("active") {
            continue;
        }
        let pid = pf.get("id").and_then(Value::as_i64).unwrap_or(0);
        let mut positions = pstore::get_positions(state, pid).await?;
        if positions.is_empty() {
            continue;
        }
        let codes: Vec<String> = positions
            .iter()
            .map(|p| {
                p.get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        let sm = pservice::series_of(state, &codes).await;
        for pos in positions.iter_mut() {
            let code = pos
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let rows = store::get_kline(&state.db, &code, "19000101", "21000101")
                .await
                .unwrap_or_default();
            let Some(last) = rows.last() else { continue };
            let close = last.get("close").and_then(Value::as_f64).unwrap_or(0.0);
            let date = last.get("date").and_then(Value::as_str).unwrap_or("");
            let same_price = Some(close) == pos.get("last_price").and_then(Value::as_f64);
            let same_date = Some(date) == pos.get("last_date").and_then(Value::as_str);
            if !same_price || !same_date {
                pservice::update_position_price(state, pid, pos, close, date, sm.get(&code))
                    .await?;
            }
        }
        let cash = pf.get("cash").and_then(Value::as_f64).unwrap_or(0.0);
        let pos_value: f64 = positions
            .iter()
            .map(|p| {
                pservice::effective_shares(p)
                    * p.get("last_price")
                        .and_then(Value::as_f64)
                        .or_else(|| p.get("avg_cost").and_then(Value::as_f64))
                        .unwrap_or(0.0)
            })
            .sum();
        let pos_value = crate::modules::common::py_round(pos_value, 2);
        let nav = crate::modules::common::py_round(cash + pos_value, 2);
        pstore::save_nav(
            state,
            pid,
            today,
            nav,
            crate::modules::common::py_round(cash, 2),
            pos_value,
        )
        .await?;
        refreshed += 1;
    }
    Ok(refreshed)
}

/// 只补日更的「秒级」步骤组，返回失败步骤名数组。
pub async fn run_light_only(state: &AppState) -> AppResult<Value> {
    let today = crate::time::today_ymd();
    let failed = run_light_steps(state, &today).await;
    Ok(serde_json::json!(failed))
}

/// 秒级步骤组：每步幂等、单步开销小，失败后值得单独重跑。返回失败步骤名。
async fn run_light_steps(state: &AppState, today: &str) -> Vec<String> {
    use crate::modules::data_admin::fetcher;
    let mut failed: Vec<String> = Vec::new();

    // 先补最近缺失的涨停池（内部顺带抓当日成交额）；失败只告警。
    if let Err(e) = fetcher::catch_up_recent_pools(state, 10).await {
        tracing::warn!("daily: 涨停池补抓失败：{e}");
    }
    match fetcher::ensure_market_amount(state, today).await {
        Ok(r) if r.get("status").and_then(Value::as_str) == Some("failed") => {
            tracing::warn!("daily: 成交额未发布");
            failed.push("成交额".into());
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!("daily: 成交额失败：{e}");
            failed.push("成交额".into());
        }
    }
    if let Err(e) = fetcher::backfill_market_amount(state, 10).await {
        tracing::warn!("daily: 成交额补抓失败：{e}");
    }
    if let Err(e) = fetcher::ensure_snapshot(state, today).await {
        tracing::warn!("daily: 快照失败：{e}");
        failed.push("快照".into());
    }
    match crate::modules::fundflow::ensure_sector_flow(state, today).await {
        Ok(r) => {
            let st = r.get("status").and_then(Value::as_str).unwrap_or("");
            if st != "ok" && st != "cached" {
                tracing::warn!("daily: 板块资金未入库：{st}");
                failed.push("板块资金".into());
            }
        }
        Err(e) => {
            tracing::warn!("daily: 板块资金失败：{e}");
            failed.push("板块资金".into());
        }
    }
    match crate::modules::fundflow::snapshot_rank_boards(state).await {
        Ok(r) => tracing::info!(
            "daily: 资金趋势榜单落库 创业板权重 {} 只 / 成交额 {} 只（{} {}）",
            r["cyb"],
            r["amount"],
            r["source"],
            r["date"]
        ),
        Err(e) => {
            tracing::warn!("daily: 资金趋势榜单落库失败：{e}");
            failed.push("资金趋势榜单".into());
        }
    }
    // 涨停跟踪补跑入池（用 catch_up_pool 而非单日 pool_from_limit_up，部署漏跑可自愈）
    match crate::modules::track::engine::catch_up_pool(state, None, None, 20).await {
        Ok(c) => {
            let added = c["added"].as_i64().unwrap_or(0);
            if added > 0 || c["missing_total"].as_i64().unwrap_or(0) > 0 {
                tracing::info!(
                    "daily: 涨停跟踪入池 补跑缺失 {} 新增 {added} 只",
                    c["missing_total"]
                );
            }
        }
        Err(e) => {
            tracing::warn!("daily: 涨停跟踪入池失败：{e}");
            failed.push("涨停跟踪入池".into());
        }
    }

    // 支撑位存量修复（每天最多一次，meta 标记）
    match crate::modules::track::migrate::daily_migration(state, today).await {
        Ok(Some(r)) => tracing::info!("daily: 涨停跟踪存量维护 {:?}", r),
        Ok(None) => {}
        Err(e) => {
            tracing::warn!("daily: 涨停跟踪支撑位修复失败：{e}");
            failed.push("涨停跟踪支撑位".into());
        }
    }

    match crate::modules::live::market_live::fetch_yesterday_zt(state, Some(today)).await {
        Ok(v) => {
            let items = v
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !items.is_empty()
                && !crate::modules::live::store::yesterday_zt_perf_exists(state, today)
                    .await
                    .unwrap_or(false)
            {
                let rows = crate::modules::live::store::to_rows(today, &items);
                match crate::modules::live::store::save_yesterday_zt_perf(state, &rows).await {
                    Ok(n) => tracing::info!("daily: 昨涨停表现落库 {today} {n} 只"),
                    Err(e) => {
                        tracing::warn!("daily: 昨涨停表现落库失败：{e}");
                        failed.push("昨涨停表现".into());
                    }
                }
            }
        }
        Err(e) => {
            tracing::warn!("daily: 昨涨停表现落库失败：{e}");
            failed.push("昨涨停表现".into());
        }
    }
    failed
}
