//! 国家队持仓透视 · 分析引擎 v2.0（对齐 `app/nationaltm/engine.py`）。
//!
//! 多窗口 VWAP（30/60/90 天）+ 历史回溯成本 + 置信等级 A/B/C/D + 三档成本区间。
use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate};
use serde_json::{json, Map, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;

use super::TAG_GROUPS;

const COST_OPT_FACTOR: f64 = 0.95;
const COST_CON_FACTOR: f64 = 1.05;
const VWAP_WINDOWS: [i64; 3] = [30, 60, 90];

/// Python `round(x, digits)`：对二进制浮点的精确十进制值做 ties-to-even。
pub fn py_round(x: f64, digits: i32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let d = digits.max(0) as usize;
    format!("{x:.d$}").parse::<f64>().unwrap_or(x)
}

fn num(row: &RowMap, k: &str) -> f64 {
    row.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}
fn opt_num(row: &RowMap, k: &str) -> Option<f64> {
    row.get(k).and_then(Value::as_f64)
}
fn str_<'a>(row: &'a RowMap, k: &str) -> &'a str {
    row.get(k).and_then(Value::as_str).unwrap_or("")
}

/// 机构名通配匹配（对齐 `engine._fnmatch`）。
pub fn fnmatch(text: &str, pattern: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.starts_with('*') && pattern.ends_with('*') && pattern.len() >= 2 {
        text.contains(&pattern[1..pattern.len() - 1])
    } else if let Some(rest) = pattern.strip_prefix('*') {
        text.ends_with(rest)
    } else if let Some(rest) = pattern.strip_suffix('*') {
        text.starts_with(rest)
    } else {
        text == pattern
    }
}

/// 机构分组名（对齐 `engine.match_tag_group`，未命中返回「其他机构」）。
pub fn match_tag_group(holder_name: &str) -> &'static str {
    for (group, patterns) in TAG_GROUPS {
        for pat in patterns.iter() {
            if fnmatch(holder_name, pat) {
                return group;
            }
        }
    }
    "其他机构"
}

/// 读取某票全部原始日线（对齐 Python `_load_market_rows`）。
pub async fn load_market_rows(state: &AppState, ts_code: &str) -> Vec<RowMap> {
    db::fetch_all(
        &state.db,
        "SELECT trade_date, amount, volume FROM nt_market_data WHERE ts_code = ? ORDER BY trade_date",
        &[DbVal::text(ts_code)],
    )
    .await
    .unwrap_or_default()
}

/// 基于预加载行情/因子序列计算多窗口 VWAP（对齐 Python `get_multi_window_vwap` 缓存参数）。
pub fn get_multi_window_vwap_preloaded(
    ts_code: &str,
    end_date: &str,
    series: &crate::adjust::FactorSeries,
    latest_date: &str,
    market_rows: &[RowMap],
) -> HashMap<i64, f64> {
    let _ = ts_code;
    let mut results: HashMap<i64, f64> = HashMap::new();
    for w in VWAP_WINDOWS {
        results.insert(w, 0.0);
    }
    let Ok(end) = NaiveDate::parse_from_str(end_date, "%Y%m%d") else {
        return results;
    };
    let max_w = *VWAP_WINDOWS.iter().max().unwrap_or(&90);
    let start_all = (end - Duration::days(max_w)).format("%Y%m%d").to_string();
    let end_str = end.format("%Y%m%d").to_string();
    let basis = if !latest_date.is_empty() {
        latest_date.to_string()
    } else {
        end_str.clone()
    };
    let f_basis = series.at(&basis);
    for w in VWAP_WINDOWS {
        let start = (end - Duration::days(w)).format("%Y%m%d").to_string();
        let mut amt_sum = 0.0f64;
        let mut vol_sum = 0.0f64;
        for r in market_rows {
            let td = str_(r, "trade_date");
            if td >= start.as_str() && td <= end_str.as_str() {
                let amt = opt_num(r, "amount").unwrap_or(0.0);
                let vol = opt_num(r, "volume").unwrap_or(0.0);
                let f_t = series.at(td);
                let scale = if f_basis != 0.0 { f_t / f_basis } else { 1.0 };
                amt_sum += amt * scale;
                vol_sum += vol;
            }
        }
        let vwap = if vol_sum > 0.0 {
            amt_sum / (vol_sum * 100.0)
        } else {
            0.0
        };
        results.insert(w, vwap);
    }
    let _ = start_all;
    results
}

/// 多窗口 VWAP（按基准日复权折算 amount）：兼容未预加载调用。
pub async fn get_multi_window_vwap(
    state: &AppState,
    ts_code: &str,
    end_date: &str,
) -> AppResult<HashMap<i64, f64>> {
    let market_rows = load_market_rows(state, ts_code).await;
    let code6 = ts_code.split('.').next().unwrap_or(ts_code);
    let series = crate::store::load_factor_series(&state.db, &[code6.to_string()])
        .await
        .ok()
        .and_then(|mut m| m.remove(code6))
        .unwrap_or_default();
    let latest_date = db::fetch_scalar_str(
        &state.db,
        "SELECT MAX(trade_date) FROM nt_market_data WHERE ts_code = ?",
        &[DbVal::text(ts_code)],
    )
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    Ok(get_multi_window_vwap_preloaded(
        ts_code,
        end_date,
        &series,
        &latest_date,
        &market_rows,
    ))
}

fn to_latest_basis(
    raw_price: f64,
    price_date: &str,
    latest_date: &str,
    series: &crate::adjust::FactorSeries,
) -> f64 {
    if raw_price <= 0.0 {
        return 0.0;
    }
    if series.is_empty() || latest_date.is_empty() {
        return raw_price;
    }
    let f_latest = series.at(latest_date);
    if f_latest == 0.0 {
        return raw_price;
    }
    raw_price * series.at(price_date) / f_latest
}

/// 按盈亏率划分状态（对齐 `engine.classify_status`）。
pub fn classify_status(profit_rate: f64) -> &'static str {
    if profit_rate > 0.20 {
        "高利"
    } else if profit_rate > 0.0 {
        "盈利"
    } else if profit_rate > -0.10 {
        "被套"
    } else {
        "深套"
    }
}

/// 分配置信等级 A/B/C/D（对齐 `engine.assign_confidence`）。
pub fn assign_confidence(
    has_hist_cost: bool,
    consecutive_periods: i64,
    has_all_windows: bool,
) -> &'static str {
    if has_hist_cost && consecutive_periods >= 3 && has_all_windows {
        "A"
    } else if has_hist_cost || (consecutive_periods >= 2 && has_all_windows) {
        "B"
    } else if has_all_windows {
        "C"
    } else {
        "D"
    }
}

/// 生成变动分析文案（对齐 `engine.generate_change_analysis`）。
pub fn generate_change_analysis(
    row: &RowMap,
    prev_row: Option<&RowMap>,
    hist_cost: f64,
    curr_price: f64,
    first_buy_date: Option<&str>,
    window_vwap: &HashMap<i64, f64>,
) -> String {
    let end_date = str_(row, "end_date");
    let Some(prev) = prev_row else {
        if let Some(fb) = first_buy_date {
            if let (Ok(fb), Ok(ed)) = (
                NaiveDate::parse_from_str(fb, "%Y%m%d"),
                NaiveDate::parse_from_str(end_date, "%Y%m%d"),
            ) {
                if (ed - fb).num_days() > 180 {
                    let y: String = end_date.chars().take(4).collect();
                    return format!("🔹 披露持仓稳定（{y}Q 起首次观察）");
                }
            }
        }
        return "🆕 首次观察持仓".to_string();
    };

    let hold_now = num(row, "hold_amount");
    let hold_prev = num(prev, "hold_amount");
    if hold_now == hold_prev {
        return format!("🔹 披露持仓未变（{}）", str_(prev, "end_date"));
    }
    let diff = hold_now - hold_prev;
    let pct_chg = if hold_prev > 0.0 {
        diff / hold_prev * 100.0
    } else {
        0.0
    };
    let tag = if diff > 0.0 {
        "🔺 披露增持"
    } else {
        "🔻 披露减持"
    };
    let w60 = window_vwap.get(&60).copied().unwrap_or(0.0);
    let w60_str = if w60 > 0.0 {
        format!("{w60:.2}")
    } else {
        "未知".to_string()
    };
    let mut vs_first = String::new();
    if hist_cost > 0.0 && w60 > 0.0 {
        vs_first = format!(" (较回溯{:+.1}%)", (w60 - hist_cost) / hist_cost * 100.0);
    }
    let mut vs_curr = String::new();
    if curr_price > 0.0 && w60 > 0.0 {
        vs_curr = format!(", 现价较其{:+.1}%", (curr_price - w60) / w60 * 100.0);
    }
    format!(
        "({end_date}) {tag}{:.1}% | 60日VWAP≈{w60_str}{vs_first}{vs_curr}",
        pct_chg.abs()
    )
}

fn count_confidence(results: &[Map<String, Value>]) -> Map<String, Value> {
    let mut dist: Map<String, Value> = Map::new();
    for r in results {
        let lv = r
            .get("confidence")
            .and_then(Value::as_str)
            .unwrap_or("D")
            .to_string();
        let n = dist.get(&lv).and_then(Value::as_i64).unwrap_or(0) + 1;
        dist.insert(lv, Value::from(n));
    }
    dist
}

/// 运行完整分析引擎 v2.0（对齐 `engine.run_analysis`）。
pub async fn run_analysis(state: &AppState) -> AppResult<Value> {
    let mode = super::nt_kline_mode(state).await;
    if mode != "raw" {
        return Ok(json!({"status":"migrating","rows":0,"mode":mode}));
    }
    tracing::info!("国家队分析引擎 v2: 开始");

    // 1. 最新价格
    let mut latest_prices: HashMap<String, f64> = HashMap::new();
    let mut latest_dates: HashMap<String, String> = HashMap::new();
    match db::fetch_all(
        &state.db,
        "SELECT t1.ts_code, t1.close, t1.trade_date FROM nt_market_data t1 \
         INNER JOIN (SELECT ts_code, MAX(trade_date) AS max_date FROM nt_market_data GROUP BY ts_code) t2 \
           ON t1.ts_code = t2.ts_code AND t1.trade_date = t2.max_date",
        &[],
    )
    .await
    {
        Ok(rows) => {
            for r in rows {
                if let (Some(c), Some(v)) = (
                    r.get("ts_code").and_then(Value::as_str),
                    opt_num(&r, "close").filter(|v| *v != 0.0),
                ) {
                    latest_prices.insert(c.to_string(), v);
                }
                if let (Some(c), Some(d)) = (r.get("ts_code").and_then(Value::as_str), r.get("trade_date").and_then(Value::as_str)) {
                    latest_dates.insert(c.to_string(), d.to_string());
                }
            }
        }
        Err(e) => tracing::warn!(
            "加载最新价格失败 {}",
            e.message().chars().take(100).collect::<String>()
        ),
    }

    // 2. 历史回溯成本（源 SELECT 不含 confidence 列，缺省恒为 "B"）
    let mut hist_costs: HashMap<(String, String), f64> = HashMap::new();
    let mut hist_conf: HashMap<(String, String), String> = HashMap::new();
    let mut first_dates: HashMap<(String, String), String> = HashMap::new();
    let mut hist_basis: HashMap<(String, String), String> = HashMap::new();
    let mut calc_dates: HashMap<(String, String), String> = HashMap::new();
    if let Ok(rows) = db::fetch_all(
        &state.db,
        "SELECT ts_code, holder_name, hist_cost, first_buy_date, basis_date, calc_date FROM nt_history_cost",
        &[],
    )
    .await
    {
        for r in rows {
            let key = (
                str_(&r, "ts_code").to_string(),
                str_(&r, "holder_name").to_string(),
            );
            if let Some(c) = opt_num(&r, "hist_cost").filter(|v| *v > 0.0) {
                hist_costs.insert(key.clone(), c);
                let conf = r
                    .get("confidence")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("B")
                    .to_string();
                hist_conf.insert(key.clone(), conf);
            }
            if let Some(b) = r
                .get("basis_date")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                hist_basis.insert(key.clone(), b.to_string());
            }
            if let Some(f) = r.get("first_buy_date").and_then(Value::as_str) {
                if !f.is_empty() {
                    first_dates.insert(key.clone(), f.to_string());
                }
            }
            if let Some(cd) = r.get("calc_date").and_then(Value::as_str) {
                if !cd.is_empty() {
                    let s10: String = cd.chars().take(10).collect();
                    calc_dates.insert(key, s10.replace('-', ""));
                }
            }
        }
    }

    // 3. 股东数据
    let raw_rows = db::fetch_all(
        &state.db,
        "SELECT s.*, b.name FROM nt_shareholders s \
         LEFT JOIN nt_stock_basic b ON s.ts_code = b.ts_code \
         WHERE s.report_type = 'TOP10' \
         ORDER BY s.ts_code, s.holder_name, s.end_date",
        &[],
    )
    .await?;
    let rows: Vec<RowMap> = raw_rows
        .into_iter()
        .filter(|r| !crate::codes::is_bj_ts_code(str_(r, "ts_code")))
        .collect();
    if rows.is_empty() {
        tracing::warn!("无股东数据，跳过分析");
        return Ok(json!({"status": "empty", "rows": 0}));
    }

    // 4. 按 (ts_code, holder_name) 分组（保持首次出现的顺序）
    let mut order: Vec<(String, String)> = Vec::new();
    let mut market_cache: HashMap<String, Vec<RowMap>> = HashMap::new();
    let mut grouped: HashMap<(String, String), Vec<RowMap>> = HashMap::new();
    for r in rows.iter() {
        let key = (
            str_(r, "ts_code").to_string(),
            str_(r, "holder_name").to_string(),
        );
        if !grouped.contains_key(&key) {
            order.push(key.clone());
        }
        grouped.entry(key).or_default().push(r.clone());
    }

    // 5. 更新 stock_basic
    let codes_to_save: HashSet<String> = rows
        .iter()
        .map(|r| str_(r, "ts_code").to_string())
        .collect();
    if !codes_to_save.is_empty() {
        let mut codes_list: Vec<String> = codes_to_save.iter().cloned().collect();
        codes_list.sort();
        let mut name_map: HashMap<String, String> = HashMap::new();
        let ph = vec!["?"; codes_list.len()].join(",");
        let binds: Vec<DbVal> = codes_list.iter().map(DbVal::text).collect();
        if let Ok(found) = db::fetch_all(
            &state.db,
            &format!("SELECT code, name FROM stock_list WHERE code IN ({ph})"),
            &binds,
        )
        .await
        {
            for fr in found {
                name_map.insert(
                    str_(&fr, "code").to_string(),
                    fr.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                );
            }
        }
        let mut tx = state.db.begin().await?;
        for code in &codes_list {
            let name = name_map.get(code).cloned().unwrap_or_default();
            let sql = crate::db::dialect_sql(&crate::db::upsert_sql_for(
                crate::db::dialect(),
                "nt_stock_basic",
                &["ts_code", "name"],
                &["ts_code"],
            ));
            sqlx::query(&sql)
                .bind(code)
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }

    let mut series_map: HashMap<String, crate::adjust::FactorSeries> = HashMap::new();
    for (ts_code, _) in &order {
        if !series_map.contains_key(ts_code) {
            let code6 = ts_code.split('.').next().unwrap_or(ts_code).to_string();
            let s = crate::store::load_factor_series(&state.db, std::slice::from_ref(&code6))
                .await
                .ok()
                .and_then(|mut m| m.remove(&code6))
                .unwrap_or_default();
            series_map.insert(ts_code.clone(), s);
        }
    }
    // 6. 逐组分析
    let mut results: Vec<Map<String, Value>> = Vec::new();
    for (ts_code, holder_name) in &order {
        let group_rows = &grouped[&(ts_code.clone(), holder_name.clone())];
        let mut sorted: Vec<&RowMap> = group_rows.iter().collect();
        sorted.sort_by(|a, b| str_(a, "end_date").cmp(str_(b, "end_date")));

        // 连续观察期数（用于置信度评估）
        let mut consecutive: i64 = 0;
        for i in 1..sorted.len() {
            match (
                NaiveDate::parse_from_str(str_(sorted[i - 1], "end_date"), "%Y%m%d"),
                NaiveDate::parse_from_str(str_(sorted[i], "end_date"), "%Y%m%d"),
            ) {
                (Ok(d_prev), Ok(d_cur)) => {
                    if (d_cur - d_prev).num_days() <= 200 {
                        consecutive += 1;
                    } else {
                        consecutive = 0;
                    }
                }
                _ => consecutive = 0,
            }
        }

        // 源实现中 prev_row 仅在 is_latest（最后一根）分支内被赋值，实际恒为 None。
        let prev_row: Option<&RowMap> = None;
        let key = (ts_code.clone(), holder_name.clone());
        let hist_cost_raw = hist_costs.get(&key).copied().unwrap_or(0.0);
        let curr_price = latest_prices.get(ts_code).copied().unwrap_or(0.0);
        let first_buy = first_dates.get(&key).map(String::as_str);
        let latest_d = latest_dates.get(ts_code).cloned().unwrap_or_default();

        for (idx, row) in sorted.iter().enumerate() {
            let end_date_str = str_(row, "end_date");
            let is_latest = idx == sorted.len() - 1;
            let hist_date = hist_basis
                .get(&key)
                .cloned()
                .or_else(|| first_dates.get(&key).cloned())
                .or_else(|| calc_dates.get(&key).cloned())
                .unwrap_or_else(|| end_date_str.to_string());
            let series = series_map.get(ts_code).cloned().unwrap_or_default();
            let hist_cost = if hist_cost_raw > 0.0 {
                to_latest_basis(
                    hist_cost_raw,
                    &hist_date,
                    if latest_d.is_empty() {
                        end_date_str
                    } else {
                        &latest_d
                    },
                    &series,
                )
            } else {
                0.0
            };

            let window_vwap = {
                let mr = market_cache.entry(ts_code.clone()).or_default();
                let loaded = if mr.is_empty() {
                    let rows = load_market_rows(state, ts_code).await;
                    *mr = rows;
                    mr.as_slice()
                } else {
                    mr.as_slice()
                };
                get_multi_window_vwap_preloaded(ts_code, end_date_str, &series, &latest_d, loaded)
            };
            let w30 = window_vwap.get(&30).copied().unwrap_or(0.0);
            let w60 = window_vwap.get(&60).copied().unwrap_or(0.0);
            let w90 = window_vwap.get(&90).copied().unwrap_or(0.0);
            let has_all_windows = w30 > 0.0 && w60 > 0.0 && w90 > 0.0;

            let (est_cost_opt, est_cost_bas, est_cost_con, cost_source, confidence) =
                if hist_cost > 0.0 {
                    (
                        hist_cost * COST_OPT_FACTOR,
                        hist_cost,
                        hist_cost * COST_CON_FACTOR,
                        "⏳ 历史回溯",
                        hist_conf.get(&key).cloned().unwrap_or_else(|| "B".into()),
                    )
                } else if w60 > 0.0 {
                    (
                        py_round(w60 * COST_OPT_FACTOR, 2),
                        py_round(w60, 2),
                        py_round(w60 * COST_CON_FACTOR, 2),
                        "⚡️ 近期估算",
                        assign_confidence(false, consecutive, has_all_windows).to_string(),
                    )
                } else {
                    (0.0, 0.0, 0.0, "未知", "D".to_string())
                };

            let calc_profit = |cost: f64| -> f64 {
                if cost > 0.0 && curr_price > 0.0 {
                    (curr_price - cost) / cost
                } else {
                    0.0
                }
            };
            let profit_opt = calc_profit(est_cost_opt);
            let profit_bas = calc_profit(est_cost_bas);
            let profit_con = calc_profit(est_cost_con);
            let status = classify_status(profit_bas);

            let change_text = generate_change_analysis(
                row,
                prev_row,
                hist_cost,
                curr_price,
                first_buy,
                &window_vwap,
            );

            let opt_v = |v: f64| {
                if v > 0.0 {
                    Value::from(py_round(v, 2))
                } else {
                    Value::Null
                }
            };
            let opt_r = |v: f64| {
                if v != 0.0 {
                    Value::from(py_round(v, 4))
                } else {
                    Value::Null
                }
            };

            let mut m = Map::new();
            m.insert("ts_code".into(), Value::from(ts_code.as_str()));
            m.insert("holder_name".into(), Value::from(holder_name.as_str()));
            m.insert("period_end".into(), Value::from(end_date_str));
            m.insert("hold_amount".into(), json!(num(row, "hold_amount")));
            m.insert("est_cost".into(), json!(py_round(est_cost_bas, 2)));
            m.insert("est_cost_opt".into(), opt_v(est_cost_opt));
            m.insert("est_cost_con".into(), opt_v(est_cost_con));
            m.insert("curr_price".into(), json!(py_round(curr_price, 2)));
            m.insert("profit_rate".into(), json!(py_round(profit_bas, 4)));
            m.insert("profit_rate_opt".into(), opt_r(profit_opt));
            m.insert("profit_rate_con".into(), opt_r(profit_con));
            m.insert("status".into(), Value::from(status));
            m.insert("cost_source".into(), Value::from(cost_source));
            m.insert("confidence".into(), Value::from(confidence));
            m.insert(
                "first_buy_date".into(),
                first_buy
                    .map(|s| Value::from(s.to_string()))
                    .unwrap_or(Value::Null),
            );
            m.insert("change_analysis".into(), Value::from(change_text));
            m.insert(
                "is_latest".into(),
                Value::from(if is_latest { 1 } else { 0 }),
            );
            m.insert(
                "update_time".into(),
                Value::from(
                    crate::time::now_cn()
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string(),
                ),
            );
            results.push(m);
        }
    }

    // 7. 写入结果表（先清旧数据再整体写入）；有股东数据但 0 结果时跳过写库
    if results.is_empty() {
        tracing::error!(
            "分析 v2: 有 {} 条股东记录但生成 0 条分析结果，跳过写库以避免清空持仓",
            rows.len()
        );
        return Ok(json!({
            "status": "error",
            "reason": "analysis_produced_no_results",
            "total_rows": rows.len(),
            "analysis_rows": 0,
        }));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query(&crate::db::dialect_sql("DELETE FROM nt_positions_analysis"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    db::upsert_many(&state.db, "nt_positions_analysis", &results, &["id"]).await?;

    let latest_count = results
        .iter()
        .filter(|r| r.get("is_latest").and_then(Value::as_i64) == Some(1))
        .count();
    tracing::info!(
        "分析 v2 完成: 处理 {} 条股东记录 → {} 条分析结果",
        rows.len(),
        results.len()
    );
    Ok(json!({
        "status": "ok",
        "total_rows": rows.len(),
        "analysis_rows": results.len(),
        "latest_count": latest_count,
        "confidence_dist": count_confidence(&results),
    }))
}

/// 修复现有分析结果的成本区间字段（对齐 `engine.run_repair_analysis`）。
///
/// 源实现在一个连接内逐条 UPDATE、结束时统一 commit；任何异常回滚并返回
/// `{"updated": 0, "error": str(e)[:200]}`（不向调用方抛错）。
pub async fn run_repair_analysis(state: &AppState) -> AppResult<Value> {
    let mode = super::nt_kline_mode(state).await;
    if mode != "raw" {
        return Ok(json!({"status":"migrating","rows":0,"updated":0,"mode":mode}));
    }
    match repair_analysis_inner(state).await {
        Ok(updated) => {
            tracing::info!("成本区间修复: 更新 {updated} 条记录");
            Ok(json!({"updated": updated}))
        }
        Err(e) => {
            let msg: String = e.message().chars().take(200).collect();
            tracing::warn!(
                "成本区间修复失败: {}",
                e.message().chars().take(100).collect::<String>()
            );
            Ok(json!({"updated": 0, "error": msg}))
        }
    }
}

async fn repair_analysis_inner(state: &AppState) -> AppResult<i64> {
    let raw_rows = db::fetch_all(
        &state.db,
        "SELECT id, ts_code, holder_name, period_end, est_cost, curr_price \
         FROM nt_positions_analysis WHERE is_latest = 1",
        &[],
    )
    .await?;
    let rows: Vec<RowMap> = raw_rows
        .into_iter()
        .filter(|r| !crate::codes::is_bj_ts_code(str_(r, "ts_code")))
        .collect();
    let mut updated = 0i64;
    // 预加载最新交易日、复权因子与行情，避免逐行查询（对齐 Python run_repair_analysis）
    let mut latest_dates: HashMap<String, String> = HashMap::new();
    if let Ok(latest_rows) = db::fetch_all(
        &state.db,
        "SELECT t1.ts_code, t1.close, t1.trade_date FROM nt_market_data t1 \
         INNER JOIN (SELECT ts_code, MAX(trade_date) AS max_date FROM nt_market_data GROUP BY ts_code) t2 \
           ON t1.ts_code = t2.ts_code AND t1.trade_date = t2.max_date",
        &[],
    )
    .await
    {
        for r in latest_rows {
            if opt_num(&r, "close").filter(|v| *v != 0.0).is_some() {
                if let (Some(c), Some(d)) = (
                    r.get("ts_code").and_then(Value::as_str),
                    r.get("trade_date").and_then(Value::as_str),
                ) {
                    latest_dates.insert(c.to_string(), d.to_string());
                }
            }
        }
    }
    let wanted_codes: Vec<String> = {
        let mut set = HashSet::new();
        for r in &rows {
            let c = str_(r, "ts_code");
            if !c.is_empty() {
                set.insert(c.to_string());
            }
        }
        set.into_iter().collect()
    };
    let code6s: Vec<String> = {
        let mut set = HashSet::new();
        for c in &wanted_codes {
            set.insert(c.split('.').next().unwrap_or(c).to_string());
        }
        set.into_iter().collect()
    };
    let factor_by_code6 = crate::store::load_factor_series(&state.db, &code6s)
        .await
        .unwrap_or_default();
    let mut series_map: HashMap<String, crate::adjust::FactorSeries> = HashMap::new();
    let mut market_cache: HashMap<String, Vec<RowMap>> = HashMap::new();
    for ts_code in &wanted_codes {
        let code6 = ts_code.split('.').next().unwrap_or(ts_code);
        series_map.insert(
            ts_code.clone(),
            factor_by_code6.get(code6).cloned().unwrap_or_default(),
        );
        let mr = load_market_rows(state, ts_code).await;
        market_cache.insert(ts_code.clone(), mr);
    }
    let mut tx = state.db.begin().await?;
    for r in &rows {
        let ts_code = str_(r, "ts_code");
        let end_date = str_(r, "period_end");
        let curr_price = num(r, "curr_price");
        let series = series_map.get(ts_code).cloned().unwrap_or_default();
        let latest_date = latest_dates
            .get(ts_code)
            .map(String::as_str)
            .unwrap_or(end_date);
        let market_rows = market_cache.get(ts_code).map(Vec::as_slice).unwrap_or(&[]);
        let window_vwap =
            get_multi_window_vwap_preloaded(ts_code, end_date, &series, latest_date, market_rows);
        let w60 = window_vwap.get(&60).copied().unwrap_or(0.0);
        if w60 > 0.0 {
            let opt_cost = py_round(w60 * COST_OPT_FACTOR, 2);
            let con_cost = py_round(w60 * COST_CON_FACTOR, 2);
            let profit_opt = if opt_cost > 0.0 && curr_price > 0.0 {
                Some((curr_price - opt_cost) / opt_cost)
            } else {
                None
            };
            let profit_con = if con_cost > 0.0 && curr_price > 0.0 {
                Some((curr_price - con_cost) / con_cost)
            } else {
                None
            };
            let po = profit_opt
                .filter(|v| *v != 0.0)
                .map(|v| py_round(v, 4))
                .map(Value::from)
                .unwrap_or(Value::Null);
            let pc = profit_con
                .filter(|v| *v != 0.0)
                .map(|v| py_round(v, 4))
                .map(Value::from)
                .unwrap_or(Value::Null);
            let id = r.get("id").and_then(Value::as_i64).unwrap_or(0);
            let binds = [
                DbVal::real(opt_cost),
                DbVal::real(con_cost),
                DbVal::from_json(&po),
                DbVal::from_json(&pc),
                DbVal::Int(id),
            ];
            let upd_sql = crate::db::dialect_sql(
                "UPDATE nt_positions_analysis SET est_cost_opt=?, est_cost_con=?, \
                 profit_rate_opt=?, profit_rate_con=? WHERE id=?",
            );
            let mut q = sqlx::query(&upd_sql);
            for b in binds {
                q = match b {
                    DbVal::Null => q.bind(Option::<String>::None),
                    DbVal::Int(v) => q.bind(v),
                    DbVal::Real(v) => q.bind(v),
                    DbVal::Text(s) => q.bind(s),
                };
            }
            q.execute(&mut *tx).await?;
            updated += 1;
        }
    }
    tx.commit().await?;
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_status_matches_oracle() {
        assert_eq!(classify_status(0.3), "高利");
        assert_eq!(classify_status(0.2), "盈利");
        assert_eq!(classify_status(0.21), "高利");
        assert_eq!(classify_status(0.01), "盈利");
        assert_eq!(classify_status(0.0), "被套");
        assert_eq!(classify_status(-0.05), "被套");
        assert_eq!(classify_status(-0.1), "深套");
        assert_eq!(classify_status(-0.10001), "深套");
    }

    #[test]
    fn assign_confidence_matches_oracle() {
        assert_eq!(assign_confidence(false, 0, false), "D");
        assert_eq!(assign_confidence(false, 0, true), "C");
        assert_eq!(assign_confidence(false, 2, false), "D");
        assert_eq!(assign_confidence(false, 2, true), "B");
        assert_eq!(assign_confidence(false, 3, false), "D");
        assert_eq!(assign_confidence(false, 3, true), "B");
        assert_eq!(assign_confidence(true, 0, false), "B");
        assert_eq!(assign_confidence(true, 0, true), "B");
        assert_eq!(assign_confidence(true, 2, false), "B");
        assert_eq!(assign_confidence(true, 2, true), "B");
        assert_eq!(assign_confidence(true, 3, false), "B");
        assert_eq!(assign_confidence(true, 3, true), "A");
    }

    fn row(kv: &[(&str, Value)]) -> RowMap {
        let mut m = RowMap::new();
        for (k, v) in kv {
            m.insert((*k).to_string(), v.clone());
        }
        m
    }

    #[test]
    fn change_analysis_texts_match_oracle() {
        let row_ = row(&[
            ("end_date", json!("20251231")),
            ("hold_amount", json!(200.0)),
        ]);
        let prev = row(&[
            ("end_date", json!("20250930")),
            ("hold_amount", json!(100.0)),
        ]);
        let prev_same = row(&[
            ("end_date", json!("20250930")),
            ("hold_amount", json!(200.0)),
        ]);
        let slim = row(&[
            ("end_date", json!("20251231")),
            ("hold_amount", json!(80.0)),
        ]);
        let mut w = HashMap::new();
        w.insert(60, 12.345);
        assert_eq!(
            generate_change_analysis(&row_, None, 0.0, 10.0, Some("20250101"), &w),
            "🔹 披露持仓稳定（2025Q 起首次观察）"
        );
        assert_eq!(
            generate_change_analysis(&row_, None, 0.0, 10.0, Some("20251201"), &w),
            "🆕 首次观察持仓"
        );
        let mut w3 = w.clone();
        w3.insert(30, 1.0);
        w3.insert(90, 9.0);
        assert_eq!(
            generate_change_analysis(&row_, Some(&prev), 10.0, 13.0, None, &w3),
            "(20251231) 🔺 披露增持100.0% | 60日VWAP≈12.35 (较回溯+23.5%), 现价较其+5.3%"
        );
        assert_eq!(
            generate_change_analysis(&row_, Some(&prev_same), 0.0, 0.0, None, &HashMap::new()),
            "🔹 披露持仓未变（20250930）"
        );
        assert_eq!(
            generate_change_analysis(&slim, Some(&prev), 0.0, 0.0, None, &HashMap::new()),
            "(20251231) 🔻 披露减持20.0% | 60日VWAP≈未知"
        );
        assert_eq!(
            generate_change_analysis(&row_, Some(&prev), 0.0, 0.0, None, &HashMap::new()),
            "(20251231) 🔺 披露增持100.0% | 60日VWAP≈未知"
        );
    }

    #[test]
    fn match_tag_group_matches_oracle() {
        assert_eq!(
            match_tag_group("中央汇金资产管理有限责任公司"),
            "👑 国家队核心"
        );
        assert_eq!(match_tag_group("全国社保基金一一一组合"), "🛡️ 社保大军");
        assert_eq!(match_tag_group("某某私募"), "其他机构");
    }

    #[test]
    fn py_round_bankers() {
        assert_eq!(py_round(2.675, 2), 2.67);
        assert_eq!(py_round(2.685, 2), 2.69);
    }
}
