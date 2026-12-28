//! 持仓考古批处理（对齐 `app/nationaltm/history_trace.py`）：
//! 从东财拉取历史十大股东数据，按持股变化用 90 日 VWAP×0.95 估算加权平均成本并写入 `nt_history_cost`。
use std::collections::HashMap;

use chrono::{Duration, NaiveDate};
use serde_json::{json, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

const COST_DISCOUNT: f64 = 0.95;
const TRACE_DELAY_MIN: u64 = 300;
const TRACE_DELAY_MAX: u64 = 800;

fn str_<'a>(row: &'a RowMap, k: &str) -> &'a str {
    row.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Python `float(x or 0)`：兼容数值与数字字符串。
pub fn to_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// 股票代码 → 东财带市场后缀代码（对齐 `history_trace._get_secucode`）。
pub fn get_secucode(code: &str) -> String {
    let c = code.trim();
    if c.contains('.') {
        return c.to_string();
    }
    if crate::codes::is_bj_ts_code(c) {
        format!("{c}.BJ")
    } else if c.starts_with('6') || c.starts_with('5') || c.starts_with('9') {
        format!("{c}.SH")
    } else {
        format!("{c}.SZ")
    }
}

fn em_client(state: &AppState) -> &reqwest::Client {
    &state.http
}

/// 从东财拉取单只股票的历史十大股东数据（对齐 `_fetch_history_holders`）。
pub async fn fetch_history_holders(state: &AppState, secucode: &str) -> Vec<Value> {
    if crate::codes::is_bj_ts_code(secucode) {
        return Vec::new();
    }
    let url = std::env::var("EASTMONEY_HISTORY_URL")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "https://datacenter.eastmoney.com/securities/api/data/get".to_string());
    let mut dfs: Vec<Value> = Vec::new();
    let ms = 300 + (rand::random::<u64>() % (TRACE_DELAY_MAX - TRACE_DELAY_MIN + 1));
    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    let filter = format!("(SECUCODE=\"{secucode}\")");
    let params = [
        ("type", "RPT_F10_EH_HOLDERS"),
        ("sty", "END_DATE,HOLDER_NAME,HOLD_NUM"),
        ("filter", filter.as_str()),
        ("p", "1"),
        ("ps", "5000"),
        ("st", "END_DATE"),
        ("sr", "1"),
        ("source", "SELECT_SECU_DATA"),
        ("client", "WEB"),
    ];
    let resp = em_client(state)
        .get(&url)
        .header("Referer", "https://datacenter.eastmoney.com/")
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120.0.0.0 Safari/537.36",
        )
        .query(&params)
        .timeout(std::time::Duration::from_secs(
            state.config.fetch_timeout.max(1),
        ))
        .send()
        .await;
    match resp {
        Ok(r) => match r.json::<Value>().await {
            Ok(data) => {
                if let Some(arr) = data
                    .get("result")
                    .and_then(|r| r.get("data"))
                    .and_then(Value::as_array)
                {
                    dfs.extend(arr.iter().cloned());
                }
            }
            Err(e) => tracing::warn!(
                "考古: 股东历史接口失败 secucode={secucode} err={}",
                e.to_string().chars().take(80).collect::<String>()
            ),
        },
        Err(e) => tracing::warn!(
            "考古: 股东历史接口失败 secucode={secucode} err={}",
            e.to_string().chars().take(80).collect::<String>()
        ),
    }
    let mut normalized: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    for r in dfs {
        let holder = r
            .get("HOLDER_NAME")
            .map(|v| match v {
                Value::String(x) => x.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default()
            .trim()
            .to_string();
        if holder.is_empty() {
            continue;
        }
        let hold_amount = match r.get("HOLD_NUM") {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::String(x)) => x.trim().parse::<f64>().unwrap_or(0.0),
            Some(Value::Null) | None => 0.0,
            _ => 0.0,
        } / 10000.0;
        let end_raw: String = r
            .get("END_DATE")
            .map(|v| match v {
                Value::String(x) => x.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default()
            .chars()
            .take(10)
            .collect::<String>()
            .replace('-', "");
        if end_raw.len() != 8 || !end_raw.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if !seen.insert((holder.clone(), end_raw.clone())) {
            continue;
        }
        normalized.push(json!({
            "HOLDER_NAME": holder,
            "end_date": end_raw,
            "hold_amount": hold_amount,
        }));
    }
    normalized
}

/// 标准化名称：全角括号转半角，去空格（对齐 `_normalize_name`）。
pub fn normalize_name(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    name.replace('（', "(")
        .replace('）', ")")
        .replace(' ', "")
        .trim()
        .to_string()
}

/// 模糊匹配机构名称（对齐 `_is_match`）。
pub fn is_match(api_name: &str, target_name: &str) -> bool {
    let n_api = normalize_name(api_name);
    let n_target = normalize_name(target_name);
    if n_api == n_target {
        return true;
    }
    if n_api.is_empty() || n_target.is_empty() {
        return false;
    }
    let (shorter, longer) = if n_api.chars().count() <= n_target.chars().count() {
        (n_api.as_str(), n_target.as_str())
    } else {
        (n_target.as_str(), n_api.as_str())
    };
    longer.contains(shorter)
        && shorter.chars().count() >= 6
        && longer.chars().count() - shorter.chars().count() <= 4
}

/// 某股票的全部历史日K线（trade_date, amount, volume）。
pub async fn get_market_data(state: &AppState, code: &str) -> Vec<RowMap> {
    db::fetch_all(
        &state.db,
        "SELECT trade_date, amount, volume FROM nt_market_data WHERE ts_code = ? ORDER BY trade_date",
        &[DbVal::text(code)],
    )
    .await
    .unwrap_or_default()
}

/// 计算单个机构的加权平均成本，返回 `(hist_cost, first_buy_date, total_shares, total_invest)`。
pub fn calc_single_holder(
    holder_rows: &[RowMap],
    market_rows: &[RowMap],
) -> (f64, Option<String>, f64, f64) {
    if market_rows.is_empty() {
        return (0.0, None, 0.0, 0.0);
    }
    let mut market_map: Vec<(String, f64, f64)> = Vec::new();
    for m in market_rows {
        let td = str_(m, "trade_date").to_string();
        let amt = to_f64(m.get("amount")).unwrap_or(0.0);
        let vol = to_f64(m.get("volume")).unwrap_or(0.0);
        if vol > 0.0 {
            market_map.push((td, amt, vol));
        }
    }

    let mut sorted: Vec<&RowMap> = holder_rows.iter().collect();
    sorted.sort_by(|a, b| str_(a, "end_date").cmp(str_(b, "end_date")));

    let mut total_shares = 0.0f64;
    let mut total_cost_amt = 0.0f64;
    let mut first_buy_date: Option<String> = None;
    let mut last_hold_date: Option<String> = None;
    let mut last_shares = 0.0f64;

    for row in sorted {
        let date_str = str_(row, "end_date").to_string();
        let curr_shares = to_f64(row.get("hold_amount")).unwrap_or(0.0);

        if let Some(lhd) = &last_hold_date {
            if let (Ok(d1), Ok(d2)) = (
                NaiveDate::parse_from_str(lhd, "%Y%m%d"),
                NaiveDate::parse_from_str(&date_str, "%Y%m%d"),
            ) {
                if (d2 - d1).num_days() > 180 {
                    first_buy_date = None;
                    total_shares = 0.0;
                    total_cost_amt = 0.0;
                    last_shares = 0.0;
                }
            }
        }
        last_hold_date = Some(date_str.clone());
        let diff = curr_shares - last_shares;

        if diff > 0.0 {
            if first_buy_date.is_none() {
                first_buy_date = Some(date_str.clone());
            }
            let vwap = match NaiveDate::parse_from_str(&date_str, "%Y%m%d") {
                Ok(end_dt) => {
                    let start_str = (end_dt - Duration::days(90)).format("%Y%m%d").to_string();
                    let mut total_amt = 0.0f64;
                    let mut total_vol = 0.0f64;
                    for (td, amt, vol) in &market_map {
                        if td.as_str() >= start_str.as_str() && td.as_str() <= date_str.as_str() {
                            total_amt += *amt;
                            total_vol += *vol;
                        }
                    }
                    if total_vol > 0.0 {
                        total_amt / (total_vol * 100.0)
                    } else {
                        0.0
                    }
                }
                Err(_) => 0.0,
            };
            total_shares += diff;
            total_cost_amt += diff * vwap * COST_DISCOUNT;
        } else if diff < 0.0 && total_shares > 0.0 {
            let avg_cost = if total_shares > 0.0 {
                total_cost_amt / total_shares
            } else {
                0.0
            };
            total_cost_amt += diff * avg_cost;
            total_shares += diff;
        }
        last_shares = curr_shares;
    }
    let hist_cost = if total_shares > 0.0 {
        total_cost_amt / total_shares
    } else {
        0.0
    };
    (hist_cost, first_buy_date, total_shares, total_cost_amt)
}

/// 基于累计后复权因子的历史成本计算（对齐 Python 新版 `_calc_single_holder`）。
pub fn calc_single_holder_adj(
    holder_rows: &[RowMap],
    market_rows: &[RowMap],
    series: &crate::adjust::FactorSeries,
) -> (f64, Option<String>, f64, f64) {
    if market_rows.is_empty() {
        return (0.0, None, 0.0, 0.0);
    }
    let mut basis_date = String::new();
    for m in market_rows {
        let td = str_(m, "trade_date");
        if !td.is_empty() && td > basis_date.as_str() {
            basis_date = td.to_string();
        }
    }
    let mut f_basis = series.at(&basis_date);
    if f_basis <= 0.0 {
        f_basis = 1.0;
    }
    let mut market_map: Vec<(String, f64, f64)> = Vec::new();
    for m in market_rows {
        let td = str_(m, "trade_date").to_string();
        let amt = to_f64(m.get("amount")).unwrap_or(0.0);
        let vol = to_f64(m.get("volume")).unwrap_or(0.0);
        if vol > 0.0 {
            market_map.push((td, amt, vol));
        }
    }
    let mut sorted: Vec<&RowMap> = holder_rows.iter().collect();
    sorted.sort_by(|a, b| str_(a, "end_date").cmp(str_(b, "end_date")));
    let mut shares_q = 0.0f64;
    let mut total_cost_amt = 0.0f64;
    let mut first_buy_date: Option<String> = None;
    let mut last_hold_date: Option<String> = None;
    let mut last_shares = 0.0f64;
    for row in sorted {
        let date_str = str_(row, "end_date").to_string();
        let curr_shares = to_f64(row.get("hold_amount")).unwrap_or(0.0);
        if let Some(lhd) = &last_hold_date {
            if let (Ok(d1), Ok(d2)) = (
                NaiveDate::parse_from_str(lhd, "%Y%m%d"),
                NaiveDate::parse_from_str(&date_str, "%Y%m%d"),
            ) {
                if (d2 - d1).num_days() > 180 {
                    first_buy_date = None;
                    shares_q = 0.0;
                    total_cost_amt = 0.0;
                }
            }
        }
        last_hold_date = Some(date_str.clone());
        let mut f_date = series.at(&date_str);
        if f_date <= 0.0 {
            f_date = 1.0;
        }
        let curr_q = curr_shares * f_basis / f_date;
        let diff_q = curr_q - shares_q;
        if diff_q > 1e-9 {
            if first_buy_date.is_none() {
                first_buy_date = Some(date_str.clone());
            }
            let mut total_amt_q = 0.0f64;
            let mut total_vol = 0.0f64;
            if let Ok(end_dt) = NaiveDate::parse_from_str(&date_str, "%Y%m%d") {
                let start_str = (end_dt - Duration::days(90)).format("%Y%m%d").to_string();
                for (td, amt, vol) in &market_map {
                    if td.as_str() >= start_str.as_str() && td.as_str() <= date_str.as_str() {
                        let f_t = series.at(td);
                        let scale = if f_basis != 0.0 { f_t / f_basis } else { 1.0 };
                        total_amt_q += *amt * scale;
                        total_vol += *vol;
                    }
                }
            }
            let vwap_q = if total_vol > 0.0 {
                total_amt_q / (total_vol * 100.0)
            } else {
                0.0
            };
            total_cost_amt += diff_q * vwap_q * COST_DISCOUNT;
            shares_q = curr_q;
        } else if diff_q < -1e-9 && shares_q > 1e-9 {
            let avg_cost = total_cost_amt / shares_q;
            total_cost_amt += diff_q * avg_cost;
            shares_q = (shares_q + diff_q).max(0.0);
        } else {
            shares_q = curr_q;
        }
        last_shares = curr_shares;
    }
    let hist_cost = if shares_q > 1e-9 {
        total_cost_amt / shares_q
    } else {
        0.0
    };
    (hist_cost, first_buy_date, last_shares, total_cost_amt)
}

const TRACE_REV: &str = "2";
const TRACE_REV_KEY: &str = "nt_history_trace_rev";

pub async fn needs_basis_upgrade(state: &AppState) -> bool {
    if db::get_meta(&state.db, TRACE_REV_KEY)
        .await
        .ok()
        .flatten()
        .as_deref()
        == Some(TRACE_REV)
    {
        return false;
    }
    match db::count(&state.db, "SELECT COUNT(*) FROM nt_history_cost", &[]).await {
        Ok(n) => n > 0,
        Err(_) => false,
    }
}

/// upsert `nt_history_cost`（对齐 `_save_history_cost`）。
#[allow(clippy::too_many_arguments)]
pub async fn save_history_cost(
    state: &AppState,
    code: &str,
    holder_name: &str,
    hist_cost: f64,
    total_invest: f64,
    total_shares: f64,
    first_buy_date: &str,
    basis_date: &str,
) -> AppResult<()> {
    if crate::codes::is_bj_ts_code(code) {
        return Ok(());
    }
    let mut row = RowMap::new();
    row.insert("ts_code".into(), Value::from(code));
    row.insert("holder_name".into(), Value::from(holder_name));
    row.insert(
        "hist_cost".into(),
        json!(super::engine::py_round(hist_cost, 4)),
    );
    row.insert(
        "total_invest".into(),
        json!(super::engine::py_round(total_invest, 2)),
    );
    row.insert(
        "total_shares".into(),
        json!(super::engine::py_round(total_shares, 2)),
    );
    row.insert("first_buy_date".into(), Value::from(first_buy_date));
    row.insert("basis_date".into(), Value::from(basis_date));
    row.insert(
        "calc_date".into(),
        Value::from(
            crate::time::now_cn()
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
        ),
    );
    db::upsert_row(
        &state.db,
        "nt_history_cost",
        &row,
        &["ts_code", "holder_name"],
    )
    .await
}

/// 需要修复成本的股票代码列表（对齐 `get_repair_targets`）。
pub async fn get_repair_targets(state: &AppState) -> Vec<String> {
    db::fetch_all(
        &state.db,
        "SELECT DISTINCT ts_code FROM nt_positions_analysis \
         WHERE is_latest=1 AND cost_source LIKE '%近期估算%'",
        &[],
    )
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| r.get("ts_code").and_then(Value::as_str).map(str::to_string))
    .collect()
}

/// 按 HOLDER_NAME 分组（保持首次出现顺序，对齐 `_group_by_holder`）。
pub fn group_by_holder(rows: &[Value]) -> Vec<(String, Vec<Value>)> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<Value>> = HashMap::new();
    for r in rows {
        let name = r
            .get("HOLDER_NAME")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !groups.contains_key(&name) {
            order.push(name.clone());
        }
        groups.entry(name).or_default().push(r.clone());
    }
    order
        .into_iter()
        .map(|k| {
            let v = groups.remove(&k).unwrap_or_default();
            (k, v)
        })
        .collect()
}

/// 东财历史股东行 → `_calc_single_holder` 期望的结构：
/// `end_date` 为 `YYYYMMDD`（源 API 为 `YYYY-MM-DD HH:MM:SS`），
/// `hold_amount` 为万股（源 API `HOLD_NUM` 单位为股）。
/// 与 Python `_fetch_history_holders` 的标准化完全一致（Q-015 同步修复两端）。
pub fn api_row_to_rowmap(v: &Value) -> RowMap {
    let mut m = RowMap::new();
    // 兼容归一化后的接口行（fetch_history_holders 已产出 end_date/hold_amount 万股）
    // 与原始东财 API 行（END_DATE/HOLD_NUM 股）。
    let raw_end = v
        .get("end_date")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| v.get("END_DATE").and_then(Value::as_str))
        .unwrap_or("");
    let end_raw: String = raw_end
        .chars()
        .take(10)
        .collect::<String>()
        .replace('-', "");
    let end = if end_raw.len() == 8 && end_raw.bytes().all(|b| b.is_ascii_digit()) {
        end_raw
    } else {
        String::new()
    };
    m.insert("end_date".into(), Value::from(end));
    let hold = if let Some(v) = v.get("hold_amount") {
        match v {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
            _ => 0.0,
        }
    } else {
        let hold_raw = match v.get("HOLD_NUM") {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
            _ => 0.0,
        };
        hold_raw / 10000.0
    };
    m.insert("hold_amount".into(), serde_json::json!(hold));
    m
}

/// 把东财 API 行按目标机构名匹配（对齐 run_history_trace / run_repair 中的 matched 构造）。
pub fn match_api_rows(api_rows: &[Value], target_holders: &[String]) -> Vec<Value> {
    let mut matched: Vec<Value> = Vec::new();
    for ar in api_rows {
        let api_name = ar.get("HOLDER_NAME").and_then(Value::as_str).unwrap_or("");
        for th in target_holders {
            if is_match(api_name, th) {
                let mut copy = ar.clone();
                if let Some(obj) = copy.as_object_mut() {
                    obj.insert("HOLDER_NAME".into(), Value::from(th.clone()));
                }
                matched.push(copy);
                break;
            }
        }
    }
    matched
}

/// 执行持仓考古批处理（对齐 `run_history_trace`）。
pub async fn run_history_trace(state: &AppState, mode: &str) -> AppResult<Value> {
    let sql = if mode == "full" {
        "SELECT DISTINCT ts_code, holder_name FROM nt_shareholders WHERE report_type='TOP10'"
    } else {
        "SELECT DISTINCT s.ts_code, s.holder_name FROM nt_shareholders s \
         LEFT JOIN nt_history_cost h ON s.ts_code = h.ts_code AND s.holder_name = h.holder_name \
         WHERE s.report_type = 'TOP10' \
           AND (h.hist_cost IS NULL OR h.hist_cost = 0 OR h.basis_date IS NULL)"
    };
    let raw_rows = db::fetch_all(&state.db, sql, &[]).await?;
    let rows: Vec<RowMap> = raw_rows
        .into_iter()
        .filter(|r| !crate::codes::is_bj_ts_code(str_(r, "ts_code")))
        .collect();
    if rows.is_empty() {
        tracing::info!("考古: 无待处理任务");
        let _ = db::set_meta(&state.db, TRACE_REV_KEY, TRACE_REV).await;
        return Ok(json!({"status": "done", "processed": 0, "failed": 0, "mode": mode}));
    }

    let mut code_to_holders: HashMap<String, Vec<String>> = HashMap::new();
    for r in &rows {
        code_to_holders
            .entry(str_(r, "ts_code").to_string())
            .or_default()
            .push(str_(r, "holder_name").to_string());
    }
    let mut codes: Vec<String> = code_to_holders.keys().cloned().collect();
    codes.sort();
    let mut total_processed = 0i64;
    let mut failed_codes = 0i64;
    tracing::info!(
        "考古: 开始 {mode} 模式，涉及 {} 只票，{} 条记录",
        codes.len(),
        rows.len()
    );

    for code in &codes {
        let secucode = get_secucode(code);
        let market_rows = get_market_data(state, code).await;
        if market_rows.is_empty() {
            tracing::warn!("考古: SKIP {code} 无日线数据");
            failed_codes += 1;
            continue;
        }
        let code6 = code.split('.').next().unwrap_or(code);
        let series = match crate::store::load_factor_series(&state.db, &[code6.to_string()]).await {
            Ok(mut m) => m.remove(code6).unwrap_or_default(),
            Err(e) => {
                tracing::warn!(
                    "考古: {} 加载复权因子失败，按不复权处理 {}",
                    code,
                    e.message()
                );
                Default::default()
            }
        };
        let basis_date = market_rows
            .iter()
            .filter_map(|m| m.get("trade_date").and_then(|v| v.as_str()))
            .filter(|s| !s.is_empty())
            .max()
            .unwrap_or("")
            .to_string();
        let api_rows = fetch_history_holders(state, &secucode).await;
        if api_rows.is_empty() {
            tracing::warn!("考古: SKIP {code} 无股东历史数据");
            failed_codes += 1;
            continue;
        }
        let target_holders = code_to_holders.get(code).cloned().unwrap_or_default();
        let matched = match_api_rows(&api_rows, &target_holders);
        if matched.is_empty() {
            tracing::warn!("考古: SKIP {code} 无匹配机构");
            failed_codes += 1;
            continue;
        }
        for (holder_name, group) in group_by_holder(&matched) {
            let holder_rows: Vec<RowMap> = group.iter().map(api_row_to_rowmap).collect();
            let (hist_cost, first_date, t_shares, t_invest) =
                calc_single_holder_adj(&holder_rows, &market_rows, &series);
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
                            "考古: 写入失败 {} err={}",
                            code,
                            e.message().chars().take(80).collect::<String>()
                        );
                    } else {
                        total_processed += 1;
                    }
                }
            }
        }
    }
    let _ = db::set_meta(&state.db, TRACE_REV_KEY, TRACE_REV).await;
    tracing::info!("考古: 完成，处理 {total_processed} 条成本档案（跳过 {failed_codes} 只票）");
    Ok(json!({
        "status": "done",
        "processed": total_processed,
        "failed": failed_codes,
        "mode": mode,
        "total_records": rows.len(),
    }))
}

/// 统一错误文案辅助（供 fix_stock 等复用）。
pub fn truncate_err(e: &AppError, n: usize) -> String {
    e.message().chars().take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(kv: &[(&str, Value)]) -> RowMap {
        let mut m = RowMap::new();
        for (k, v) in kv {
            m.insert((*k).to_string(), v.clone());
        }
        m
    }

    #[test]
    fn secucode_matches_oracle() {
        assert_eq!(get_secucode("600000"), "600000.SH");
        assert_eq!(get_secucode("000001"), "000001.SZ");
        assert_eq!(get_secucode("830799"), "830799.BJ");
        assert_eq!(get_secucode("430047"), "430047.BJ");
        assert_eq!(get_secucode("600000.SH"), "600000.SH");
    }

    #[test]
    fn api_row_conversion_accepts_raw_and_normalized_shapes() {
        let raw =
            json!({"END_DATE":"2024-01-03 00:00:00","HOLD_NUM":100000,"HOLDER_NAME":"测试机构"});
        let norm = json!({"end_date":"20240103","hold_amount":10.0,"HOLDER_NAME":"测试机构"});
        let a = api_row_to_rowmap(&raw);
        let b = api_row_to_rowmap(&norm);
        for k in ["end_date", "hold_amount"] {
            assert_eq!(a.get(k), b.get(k));
        }
        assert_eq!(a.get("end_date"), Some(&json!("20240103")));
        assert_eq!(a.get("hold_amount"), Some(&json!(10.0)));
    }

    #[test]
    fn normalize_and_match_match_oracle() {
        assert_eq!(
            normalize_name(" 全国社保基金（一一一）组合 "),
            "全国社保基金(一一一)组合"
        );
        assert!(!is_match(
            "全国社保基金（一一一）组合",
            "全国社保基金一一一组合"
        ));
        assert!(is_match("全国社保基金一一一组合", "社保基金一一一组合"));
        assert!(is_match(
            "中央汇金资产管理有限责任公司",
            "中央汇金资产管理有限责任公司"
        ));
        assert!(!is_match("中央汇金资产管理有限责任公司", "汇金资产"));
        assert_eq!(get_secucode("920001"), "920001.BJ");
    }

    #[test]
    fn calc_single_holder_matches_oracle() {
        let market = vec![
            mk(&[
                ("trade_date", json!("20250101")),
                ("amount", json!(1000000.0)),
                ("volume", json!(100.0)),
            ]),
            mk(&[
                ("trade_date", json!("20250110")),
                ("amount", json!(2000000.0)),
                ("volume", json!(150.0)),
            ]),
            mk(&[
                ("trade_date", json!("20250112")),
                ("amount", json!(3000000.0)),
                ("volume", json!(100.0)),
            ]),
            mk(&[
                ("trade_date", json!("20251001")),
                ("amount", json!(500000.0)),
                ("volume", json!(10.0)),
            ]),
            mk(&[
                ("trade_date", json!("20251002")),
                ("amount", json!(510000.0)),
                ("volume", json!(10.0)),
            ]),
        ];
        let holders = vec![
            mk(&[
                ("end_date", json!("20250105")),
                ("hold_amount", json!(100.0)),
            ]),
            mk(&[
                ("end_date", json!("20250112")),
                ("hold_amount", json!(150.0)),
            ]),
            mk(&[
                ("end_date", json!("20250120")),
                ("hold_amount", json!(50.0)),
            ]),
            mk(&[
                ("end_date", json!("20260101")),
                ("hold_amount", json!(80.0)),
            ]),
        ];
        let (cost, first, shares, invest) = calc_single_holder(&holders, &market);
        assert_eq!(cost, 0.0);
        assert_eq!(first.as_deref(), Some("20260101"));
        assert_eq!(shares, 80.0);
        assert_eq!(invest, 0.0);
        let (cost, first, shares, invest) = calc_single_holder(&holders, &[]);
        assert_eq!((cost, first, shares, invest), (0.0, None, 0.0, 0.0));

        // 窗口内有行情数据时按 90 日 VWAP*0.95 累计成本
        let market2 = vec![
            mk(&[
                ("trade_date", json!("20250101")),
                ("amount", json!(1000000.0)),
                ("volume", json!(100.0)),
            ]),
            mk(&[
                ("trade_date", json!("20250112")),
                ("amount", json!(3000000.0)),
                ("volume", json!(100.0)),
            ]),
        ];
        let holders2 = vec![
            mk(&[
                ("end_date", json!("20250105")),
                ("hold_amount", json!(100.0)),
            ]),
            mk(&[
                ("end_date", json!("20250112")),
                ("hold_amount", json!(150.0)),
            ]),
            mk(&[
                ("end_date", json!("20250120")),
                ("hold_amount", json!(50.0)),
            ]),
        ];
        let (cost, first, shares, invest) = calc_single_holder(&holders2, &market2);
        // 首次 VWAP=100，第二次 VWAP=(100+300)/(2*100)=200；加仓后成本 19000/150，再减 100 股
        assert_eq!(first.as_deref(), Some("20250105"));
        assert_eq!(shares, 50.0);
        assert!((invest - 6333.333333333332).abs() < 1e-6);
        assert!((cost - 126.66666666666664).abs() < 1e-9);
    }

    #[test]
    fn group_by_holder_keeps_first_seen_order() {
        let rows = vec![
            json!({"HOLDER_NAME": "B", "x": 1}),
            json!({"HOLDER_NAME": "A", "x": 2}),
            json!({"HOLDER_NAME": "B", "x": 3}),
        ];
        let g = group_by_holder(&rows);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].0, "B");
        assert_eq!(g[0].1.len(), 2);
        assert_eq!(g[1].0, "A");
    }
}
