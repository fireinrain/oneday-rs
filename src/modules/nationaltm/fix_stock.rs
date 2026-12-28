//! 自动巡检修复机器人（对齐 `app/nationaltm/fix_stock.py`）：
//! 对 `cost_source` 为「近期估算」的股票重新抓取历史股东数据并回填 `nt_history_cost`。
use serde_json::{json, Value};

use crate::db::{self, DbVal};
use crate::error::AppResult;
use crate::state::AppState;

use super::history_trace::{
    api_row_to_rowmap, calc_single_holder_adj, fetch_history_holders, get_market_data,
    get_repair_targets, get_secucode, group_by_holder, match_api_rows, save_history_cost,
};

/// 执行自动修复（对齐 `fix_stock.run_repair`）。
pub async fn run_repair(state: &AppState) -> AppResult<Value> {
    let targets = get_repair_targets(state).await;
    if targets.is_empty() {
        tracing::info!("修复: 无需修复，所有持仓已有回溯成本");
        return Ok(json!({"status": "done", "fixed": 0, "targets": 0}));
    }
    tracing::info!("修复: 检测到 {} 只需要修复的股票", targets.len());
    let mut fixed = 0i64;

    for code in &targets {
        if crate::codes::is_bj_ts_code(code) {
            continue;
        }
        let secucode = get_secucode(code);
        let market_rows = get_market_data(state, code).await;
        if market_rows.is_empty() {
            tracing::warn!("修复: SKIP {code} 无日线数据");
            continue;
        }
        let api_rows = fetch_history_holders(state, &secucode).await;
        if api_rows.is_empty() {
            tracing::warn!("修复: SKIP {code} 无股东历史数据");
            continue;
        }
        let holder_rows = match db::fetch_all(
            &state.db,
            "SELECT holder_name, hold_amount FROM nt_shareholders WHERE ts_code = ?",
            &[DbVal::text(code)],
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(
                    "修复: {code} 处理失败 {}",
                    e.message().chars().take(100).collect::<String>()
                );
                continue;
            }
        };
        if holder_rows.is_empty() {
            continue;
        }
        let target_holders: Vec<String> = holder_rows
            .iter()
            .filter_map(|r| {
                r.get("holder_name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        let code6 = code.split('.').next().unwrap_or(code);
        let series = crate::store::load_factor_series(&state.db, &[code6.to_string()])
            .await
            .ok()
            .and_then(|mut m| m.remove(code6))
            .unwrap_or_default();
        let basis_date = market_rows
            .iter()
            .filter_map(|m| m.get("trade_date").and_then(|v| v.as_str()))
            .filter(|s| !s.is_empty())
            .max()
            .unwrap_or("")
            .to_string();
        let matched = match_api_rows(&api_rows, &target_holders);
        if matched.is_empty() {
            continue;
        }
        for (holder_name, group) in group_by_holder(&matched) {
            let rows: Vec<_> = group.iter().map(api_row_to_rowmap).collect();
            let (hist_cost, first_date, t_shares, t_invest) =
                calc_single_holder_adj(&rows, &market_rows, &series);
            if let Some(fd) = first_date {
                if hist_cost > 0.0 {
                    if let Err(e) = save_history_cost(
                        state,
                        code,
                        &holder_name,
                        hist_cost,
                        t_invest,
                        t_shares,
                        &fd,
                        &basis_date,
                    )
                    .await
                    {
                        tracing::warn!(
                            "修复: 写入失败 {code} err={}",
                            e.message().chars().take(80).collect::<String>()
                        );
                    } else {
                        fixed += 1;
                    }
                }
            }
        }
    }
    tracing::info!("修复: 完成，修复 {fixed} 条成本档案");
    Ok(json!({"status": "done", "fixed": fixed, "targets": targets.len()}))
}
