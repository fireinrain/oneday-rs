//! 清理存量库中的北交所数据（对齐 Python `app/data/bj_purge.py`）。
//!
//! 手动触发、幂等、全部删除在同一事务内完成；删除后重算竞价日汇总/日线按年汇总、
//! 清空 `api` / `bf` 前缀缓存并写审计 meta。
use serde_json::{json, Map, Value};

use crate::db::{self, DbVal};
use crate::error::AppResult;
use crate::state::AppState;

const META_KEY: &str = "bj_purged_v1";
const META_AT_KEY: &str = "bj_purged_at";

/// (表, 参与判断的代码列)。任一列命中北交所即删行。
const CODE_TABLES: &[(&str, &[&str])] = &[
    ("limit_up_pool", &["code"]),
    ("yesterday_zt_perf", &["code"]),
    ("strategy_pick_perf", &["code"]),
    ("break_pool", &["code"]),
    ("limit_down_pool", &["code"]),
    ("cb_volume_pool", &["code", "stock_code"]),
    ("daily_kline", &["code"]),
    ("adj_factor", &["code"]),
    ("kline_year_code_cnt", &["code"]),
    ("market_snapshot", &["code"]),
    ("stock_list", &["code"]),
    ("hot_rank_snapshot", &["code"]),
    ("call_auction_snapshot", &["code"]),
    ("ff_amount_top", &["code"]),
    ("ff_cyb_weight", &["code"]),
    ("stock_industry", &["code"]),
    ("wencai_subscription_pick", &["code"]),
    ("portfolio_position", &["code"]),
    ("portfolio_trade", &["code"]),
    ("game_session", &["code"]),
    ("nt_stock_basic", &["ts_code"]),
    ("nt_shareholders", &["ts_code"]),
    ("nt_market_data", &["ts_code"]),
    ("nt_stock_fundamentals", &["ts_code"]),
    ("nt_positions_analysis", &["ts_code"]),
    ("nt_corporate_actions", &["ts_code"]),
    ("nt_history_cost", &["ts_code"]),
    ("bank_rsi_daily", &["ts_code"]),
];

/// SQL 条件：该代码列属于北交所（4/8/92 开头或 .BJ / BJ 前缀写法）。
fn bj_cond(col: &str) -> String {
    format!(
        "({col} LIKE '4%' OR {col} LIKE '8%' OR {col} LIKE '92%' \
         OR UPPER(COALESCE({col}, '')) LIKE '%.BJ' OR UPPER(COALESCE({col}, '')) LIKE 'BJ%')"
    )
}

fn any_cond(cols: &[&str]) -> String {
    cols.iter()
        .map(|c| bj_cond(c))
        .collect::<Vec<_>>()
        .join(" OR ")
}

async fn tx_fetch(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    sql: &str,
    binds: &[DbVal],
) -> AppResult<Vec<db::RowMap>> {
    let sql = db::dialect_sql(sql);
    let mut q = sqlx::query(&sql);
    for b in binds {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(*v),
            DbVal::Real(v) => q.bind(*v),
            DbVal::Text(s) => q.bind(s.as_str()),
        };
    }
    let rows = q.fetch_all(&mut **tx).await?;
    Ok(rows.iter().map(db::row_to_map).collect())
}

async fn tx_count(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    sql: &str,
    binds: &[DbVal],
) -> AppResult<i64> {
    let rows = tx_fetch(tx, sql, binds).await?;
    Ok(rows
        .first()
        .and_then(|r| r.values().next())
        .and_then(|v| match v {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.parse().ok(),
            _ => None,
        })
        .unwrap_or(0))
}

async fn tx_exec(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    sql: &str,
    binds: &[DbVal],
) -> AppResult<u64> {
    let sql = db::dialect_sql(sql);
    let mut q = sqlx::query(&sql);
    for b in binds {
        q = match b {
            DbVal::Null => q.bind(Option::<String>::None),
            DbVal::Int(v) => q.bind(*v),
            DbVal::Real(v) => q.bind(*v),
            DbVal::Text(s) => q.bind(s.as_str()),
        };
    }
    Ok(q.execute(&mut **tx).await?.rows_affected())
}

fn string_col(rows: &[db::RowMap], col: &str) -> Vec<String> {
    rows.iter()
        .filter_map(|r| {
            r.get(col).map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// 清理全部北交所存量。`dry_run=true` 只统计各表将删行数，不写库/不写 meta/不清缓存。
/// 返回 `{dry_run, deleted, tables, rebuilt_call_auction_days, rebuilt_kline_year, cache_cleared}`。
pub async fn purge(state: &AppState, dry_run: bool) -> AppResult<Value> {
    let mut counts: Map<String, Value> = Map::new();
    let mut affected_ca_dates: Vec<String> = Vec::new();
    let mut deleted_kline = 0i64;

    {
        let mut tx = state.db.begin().await?;
        for (table, cols) in CODE_TABLES {
            let cond = any_cond(cols);
            let n = tx_count(
                &mut tx,
                &format!("SELECT COUNT(*) AS n FROM {table} WHERE {cond}"),
                &[],
            )
            .await?;
            if n == 0 {
                continue;
            }
            if *table == "call_auction_snapshot" {
                let rows = tx_fetch(
                    &mut tx,
                    &format!("SELECT DISTINCT date FROM {table} WHERE {cond}"),
                    &[],
                )
                .await?;
                affected_ca_dates = string_col(&rows, "date");
            }
            if dry_run {
                counts.insert((*table).to_string(), json!(n));
                continue;
            }
            if *table == "game_session" {
                for child in ["game_step", "game_trade", "game_bar"] {
                    tx_exec(
                        &mut tx,
                        &format!(
                            "DELETE FROM {child} WHERE session_id IN \
                             (SELECT id FROM game_session WHERE {cond})"
                        ),
                        &[],
                    )
                    .await?;
                }
            }
            let affected =
                tx_exec(&mut tx, &format!("DELETE FROM {table} WHERE {cond}"), &[]).await?;
            counts.insert((*table).to_string(), json!(affected));
            if *table == "daily_kline" {
                deleted_kline = affected as i64;
            }
        }

        // 跟踪池 + 明细
        let tcond = bj_cond("code");
        let tids = tx_fetch(
            &mut tx,
            &format!("SELECT id FROM track_pool WHERE {tcond}"),
            &[],
        )
        .await?;
        if !tids.is_empty() {
            counts.insert("track_pool".to_string(), json!(tids.len()));
            if !dry_run {
                tx_exec(
                    &mut tx,
                    &format!(
                        "DELETE FROM track_daily WHERE track_id IN \
                         (SELECT id FROM track_pool WHERE {tcond})"
                    ),
                    &[],
                )
                .await?;
                tx_exec(
                    &mut tx,
                    &format!("DELETE FROM track_pool WHERE {tcond}"),
                    &[],
                )
                .await?;
            }
        }

        // 自选 + 分组关联
        let wcond = bj_cond("code");
        let wids = tx_fetch(
            &mut tx,
            &format!("SELECT id FROM watchlist WHERE {wcond}"),
            &[],
        )
        .await?;
        if !wids.is_empty() {
            counts.insert("watchlist".to_string(), json!(wids.len()));
            if !dry_run {
                tx_exec(
                    &mut tx,
                    &format!(
                        "DELETE FROM watchlist_group_item WHERE watchlist_id IN \
                         (SELECT id FROM watchlist WHERE {wcond})"
                    ),
                    &[],
                )
                .await?;
                tx_exec(
                    &mut tx,
                    &format!("DELETE FROM watchlist WHERE {wcond}"),
                    &[],
                )
                .await?;
            }
        }

        // 竞价日汇总：受影响日期先删汇总，提交后按明细重算
        if !affected_ca_dates.is_empty() && !dry_run {
            let ph = vec!["?"; affected_ca_dates.len()].join(",");
            let binds: Vec<DbVal> = affected_ca_dates
                .iter()
                .map(|d| DbVal::text(d.clone()))
                .collect();
            tx_exec(
                &mut tx,
                &format!("DELETE FROM call_auction_daily_stat WHERE date IN ({ph})"),
                &binds,
            )
            .await?;
        }
        tx.commit().await?;
    }

    if dry_run {
        let deleted: i64 = counts.values().filter_map(Value::as_i64).sum();
        return Ok(json!({
            "dry_run": true,
            "deleted": deleted,
            "tables": counts,
        }));
    }

    // 事务外重算派生汇总（失败只 warning，不影响清理结果）
    affected_ca_dates.sort();
    affected_ca_dates.dedup();
    let mut rebuilt_ca = 0usize;
    if !affected_ca_dates.is_empty() {
        match crate::modules::auction::store::rebuild_call_auction_daily_stats(
            state,
            &affected_ca_dates,
        )
        .await
        {
            Ok(n) => rebuilt_ca = n,
            Err(e) => tracing::warn!(
                "重算竞价日汇总失败（不影响清理结果）：{}",
                e.message().chars().take(160).collect::<String>()
            ),
        }
    }
    // Python 语义：只要删过日线就报告 rebuilt_kline_year=True（重算失败仅告警）
    let rebuilt_kline_year = deleted_kline > 0;
    if deleted_kline > 0 {
        if let Err(e) = db::refresh_kline_year_stat(&state.db).await {
            tracing::warn!(
                "重算日线按年汇总失败（不影响清理结果）：{}",
                e.message().chars().take(160).collect::<String>()
            );
        }
    }

    let deleted_total: i64 = counts.values().filter_map(Value::as_i64).sum();
    let mut cache_cleared = 0usize;
    if deleted_total > 0 {
        cache_cleared += state.cache.invalidate_prefix("api").await;
        cache_cleared += state.cache.invalidate_prefix("bf").await;
    }

    // 记录本次清理（仅作审计/排查；不据此跳过下次手动清理）
    if let Err(e) = db::set_meta(&state.db, META_KEY, "1").await {
        tracing::warn!(
            "写入清理标记失败：{}",
            e.message().chars().take(120).collect::<String>()
        );
    }
    if let Err(e) = db::set_meta(
        &state.db,
        META_AT_KEY,
        &crate::time::now_cn()
            .format("%Y-%m-%d %H:%M:%S")
            .to_string(),
    )
    .await
    {
        tracing::warn!(
            "写入清理时间失败：{}",
            e.message().chars().take(120).collect::<String>()
        );
    }

    Ok(json!({
        "dry_run": false,
        "deleted": deleted_total,
        "tables": counts,
        "rebuilt_call_auction_days": rebuilt_ca,
        "rebuilt_kline_year": rebuilt_kline_year,
        "cache_cleared": cache_cleared,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bj_condition_matches_prefix_and_suffix_forms() {
        let c = bj_cond("code");
        assert!(c.contains("code LIKE '4%'"));
        assert!(c.contains("code LIKE '92%'"));
        assert!(c.contains("LIKE '%.BJ'"));
        assert!(any_cond(&["code", "stock_code"]).contains("stock_code"));
    }

    #[test]
    fn counts_json_sum_helper() {
        let m = Map::from_iter([("a".to_string(), json!(2)), ("b".to_string(), json!(3))]);
        let s: i64 = m.values().filter_map(Value::as_i64).sum();
        assert_eq!(s, 5);
    }

    async fn exec(pool: &sqlx::AnyPool, sql: &str) {
        db::execute(pool, sql, &[]).await.expect(sql);
    }

    async fn count(pool: &sqlx::AnyPool, sql: &str) -> i64 {
        db::count(pool, sql, &[]).await.expect(sql)
    }

    #[tokio::test]
    async fn purge_dry_run_delete_related_and_idempotent() {
        let dir = std::env::temp_dir().join(format!(
            "oneday-bj-purge-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let url = format!("sqlite://{}?mode=rwc", dir.join("stock.db").display());
        let cfg = crate::config::Config::for_test(&dir, url);
        let state = AppState::new(cfg).await.expect("test state");
        let p = &state.db;

        // 北交所（4/8/92/BJ/.BJ）与非北交所混合种子
        exec(p, "INSERT INTO limit_up_pool(date,code) VALUES ('20240102','830001'),('20240102','920001'),('20240102','430001'),('20240102','BJ430001'),('20240102','600000')").await;
        exec(p, "INSERT INTO cb_volume_pool(date,code,stock_code) VALUES ('20240102','123001','830001'),('20240102','123002','600000')").await;
        exec(p, "INSERT INTO daily_kline(code,date,close) VALUES ('830001','20240102',10),('600000','20240102',10)").await;
        exec(p, "INSERT INTO call_auction_snapshot(date,code,gap_pct,amount,vol) VALUES ('20240102','830001',1,100,10),('20240102','600000',2,200,20)").await;
        exec(
            p,
            "INSERT INTO call_auction_daily_stat(date,count) VALUES ('20240102',99)",
        )
        .await;
        exec(p, "INSERT INTO track_pool(id,code,zt_date) VALUES (1,'830001','20240102'),(2,'600000','20240102')").await;
        exec(p, "INSERT INTO track_daily(track_id,date,day_index) VALUES (1,'20240103',0),(2,'20240103',0)").await;
        exec(
            p,
            "INSERT INTO watchlist(id,code) VALUES (1,'830001'),(2,'600000')",
        )
        .await;
        exec(
            p,
            "INSERT INTO watchlist_group_item(id,group_id,watchlist_id) VALUES (1,1,1),(2,1,2)",
        )
        .await;
        exec(
            p,
            "INSERT INTO game_session(id,code) VALUES (1,'830001'),(2,'600000')",
        )
        .await;
        exec(
            p,
            "INSERT INTO game_step(session_id,day) VALUES (1,0),(2,0)",
        )
        .await;
        exec(p, "INSERT INTO game_trade(session_id) VALUES (1),(2)").await;
        exec(p, "INSERT INTO game_bar(session_id,day) VALUES (1,0),(2,0)").await;
        exec(
            p,
            "INSERT INTO stock_list(code,name) VALUES ('830001','北交所'),('600000','浦发')",
        )
        .await;

        // 1) dry-run：只统计不删除
        let dry = purge(&state, true).await.unwrap();
        assert_eq!(dry["dry_run"], true);
        assert_eq!(dry["tables"]["limit_up_pool"], 4);
        assert_eq!(dry["tables"]["cb_volume_pool"], 1);
        assert_eq!(dry["tables"]["daily_kline"], 1);
        assert_eq!(dry["tables"]["call_auction_snapshot"], 1);
        assert_eq!(dry["tables"]["track_pool"], 1);
        assert_eq!(dry["tables"]["watchlist"], 1);
        assert_eq!(dry["tables"]["game_session"], 1);
        assert_eq!(count(p, "SELECT COUNT(*) FROM limit_up_pool").await, 5);
        assert_eq!(count(p, "SELECT COUNT(*) FROM track_daily").await, 2);
        assert_eq!(db::get_meta(p, META_KEY).await.unwrap().as_deref(), None);

        // 2) 实际清理
        let res = purge(&state, false).await.unwrap();
        assert_eq!(res["dry_run"], false);
        assert!(res["deleted"].as_i64().unwrap() > 0);
        assert_eq!(res["rebuilt_call_auction_days"], 1);
        assert_eq!(res["rebuilt_kline_year"], true);
        // 代码表仅保留非北交所
        assert_eq!(
            count(p, "SELECT COUNT(*) FROM limit_up_pool WHERE code='600000'").await,
            1
        );
        assert_eq!(count(p, "SELECT COUNT(*) FROM limit_up_pool").await, 1);
        assert_eq!(count(p, "SELECT COUNT(*) FROM cb_volume_pool").await, 1);
        assert_eq!(count(p, "SELECT COUNT(*) FROM daily_kline").await, 1);
        assert_eq!(count(p, "SELECT COUNT(*) FROM stock_list").await, 1);
        // 跟踪/自选联动明细
        assert_eq!(count(p, "SELECT COUNT(*) FROM track_pool").await, 1);
        assert_eq!(count(p, "SELECT COUNT(*) FROM track_daily").await, 1);
        assert_eq!(count(p, "SELECT COUNT(*) FROM watchlist").await, 1);
        assert_eq!(
            count(p, "SELECT COUNT(*) FROM watchlist_group_item").await,
            1
        );
        // 游戏子表无孤儿，非北交所保留
        assert_eq!(count(p, "SELECT COUNT(*) FROM game_session").await, 1);
        assert_eq!(count(p, "SELECT COUNT(*) FROM game_step").await, 1);
        assert_eq!(count(p, "SELECT COUNT(*) FROM game_trade").await, 1);
        assert_eq!(count(p, "SELECT COUNT(*) FROM game_bar").await, 1);
        // 竞价汇总按剩余明细重算
        assert_eq!(
            count(p, "SELECT COUNT(*) FROM call_auction_snapshot").await,
            1
        );
        let st = db::fetch_all(
            p,
            "SELECT count FROM call_auction_daily_stat WHERE date='20240102'",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            st.first()
                .and_then(|r| r.get("count"))
                .and_then(Value::as_i64),
            Some(1)
        );
        // 日线按年汇总已重算（仅剩 1 只票）
        let yc = db::fetch_all(
            p,
            "SELECT codes, rows FROM kline_year_stat WHERE year='2024'",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            yc.first()
                .and_then(|r| r.get("codes"))
                .and_then(Value::as_i64),
            Some(1)
        );
        assert_eq!(
            yc.first()
                .and_then(|r| r.get("rows"))
                .and_then(Value::as_i64),
            Some(1)
        );
        assert_eq!(
            db::get_meta(p, META_KEY).await.unwrap().as_deref(),
            Some("1")
        );
        assert!(db::get_meta(p, META_AT_KEY).await.unwrap().is_some());

        // 3) 幂等：再跑删除 0，不触发重算
        let again = purge(&state, false).await.unwrap();
        assert_eq!(again["deleted"], 0);
        assert_eq!(again["tables"], json!({}));
        assert_eq!(again["rebuilt_call_auction_days"], 0);
        assert_eq!(again["rebuilt_kline_year"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
