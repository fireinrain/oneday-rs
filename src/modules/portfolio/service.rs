//! 组合业务逻辑：估值、指标、成交价/股数解析、搜索与快照（对齐 `app/routers/portfolio.py`）。
use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::store;

use super::store as pstore;

pub const FEE_RATE: f64 = 0.00025; // 佣金 万2.5（双向）
pub const STAMP_RATE: f64 = 0.0005; // 印花税 0.05%（卖出单边，仅股票）
pub const LOT: i64 = 100; // 一手
pub const NAME_MAX: usize = 30;

pub fn round_to(x: f64, digits: i32) -> f64 {
    // Rust 浮点空求和会得到 -0.0，Python 是 0；归一化避免 JSON 出现 "-0.0"
    let v = crate::modules::common::py_round(x, digits);
    if v == 0.0 {
        0.0
    } else {
        v
    }
}
pub fn round2(x: f64) -> f64 {
    round_to(x, 2)
}
pub fn round4(x: f64) -> f64 {
    round_to(x, 4)
}

/// 行内数值（SQLite 可能把 REAL 存成 INTEGER）。
pub fn row_f(row: &RowMap, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// 行内可选数值（NULL → None）。
pub fn row_opt_f(row: &RowMap, key: &str) -> Option<f64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

pub fn row_i(row: &RowMap, key: &str) -> i64 {
    match row.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|x| x as i64))
            .unwrap_or(0),
        _ => 0,
    }
}

pub fn row_s(row: &RowMap, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 组合名称：去首尾空白后截断到 30 字；空名回退默认值。
pub fn clean_name(raw: Option<&str>) -> String {
    let s = raw.unwrap_or("").trim();
    let truncated: String = s.chars().take(NAME_MAX).collect();
    if truncated.is_empty() {
        "我的组合".to_string()
    } else {
        truncated
    }
}

/// 场内基金(ETF/LOF/REITs)：沪市 5xxxxx，深市 15/16/18xxxx；其余按股票。
pub fn kind_of(code: &str) -> &'static str {
    if code.starts_with('5')
        || code.starts_with("15")
        || code.starts_with("16")
        || code.starts_with("18")
    {
        "fund"
    } else {
        "stock"
    }
}

pub fn symbol(code: &str) -> String {
    if crate::codes::is_bj_code(code) {
        return String::new();
    }
    if code.starts_with('6') || code.starts_with('5') || code.starts_with("11") {
        format!("sh{code}")
    } else {
        format!("sz{code}")
    }
}

fn decode_unicode_escapes(s: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 5 < chars.len() && chars[i + 1] == 'u' {
            let hex: String = chars[i + 2..i + 6].iter().collect();
            if let Ok(n) = u32::from_str_radix(&hex, 16) {
                if let Some(c) = char::from_u32(n) {
                    out.push(c);
                    i += 6;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 腾讯实时行情里的名称（基金等不在股票池的标的）。
async fn quote_name(state: &AppState, code: &str) -> String {
    let sym = symbol(code);
    if sym.is_empty() {
        return String::new();
    }
    let url = format!("https://qt.gtimg.cn/q={sym}");
    let Ok(resp) = state
        .http
        .get(&url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    else {
        return String::new();
    };
    let Ok(text) = resp.text().await else {
        return String::new();
    };
    let line = text.split(';').next().unwrap_or("");
    if let Some((_, rest)) = line.split_once("=\"") {
        return rest.split('~').nth(1).unwrap_or("").to_string();
    }
    String::new()
}

pub async fn lookup_name(state: &AppState, code: &str) -> String {
    if crate::codes::is_bj_code(code) {
        return String::new();
    }
    if let Ok(Some(r)) = crate::db::fetch_one(
        &state.db,
        "SELECT name FROM stock_list WHERE code = ?",
        &[crate::db::DbVal::text(code)],
    )
    .await
    {
        let n = row_s(&r, "name");
        if !n.is_empty() {
            return n;
        }
    }
    quote_name(state, code).await
}

const SMART_TYPES: [(&str, &str); 5] = [
    ("GP-A", "stock"),
    ("GP-B", "stock"),
    ("ETF", "fund"),
    ("LOF", "fund"),
    ("FJ", "fund"),
];

/// 腾讯智能补全（响应是 `v_hint="..."`，记录以 ^ 分隔、字段以 ~ 分隔）。
async fn smartbox(state: &AppState, q: &str, limit: i64) -> Vec<Value> {
    let resp = state
        .http
        .get("https://smartbox.gtimg.cn/s3/")
        .query(&[("v", "2"), ("q", q), ("t", "all")])
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await;
    let Ok(resp) = resp else { return Vec::new() };
    let Ok(text) = resp.text().await else {
        return Vec::new();
    };
    let mut out: Vec<Value> = Vec::new();
    for seg in text.split('^') {
        let f: Vec<&str> = seg.split('~').collect();
        if f.len() < 5 {
            continue;
        }
        let raw_type = f[4].trim().trim_matches('"');
        let Some((_, kind)) = SMART_TYPES.iter().find(|(t, _)| *t == raw_type) else {
            continue;
        };
        let code = f[1].trim();
        let raw_name = f[2].trim().trim_matches('"');
        if code.is_empty() || raw_name.is_empty() {
            continue;
        }
        if crate::codes::is_bj_code(code) {
            continue;
        }
        let name = decode_unicode_escapes(raw_name);
        if name.is_empty() {
            continue;
        }
        out.push(json!({"code": code, "name": name, "kind": kind}));
        if limit >= 0 && out.len() as i64 >= limit {
            break;
        }
    }
    out
}

/// 本地股票池优先，腾讯补全补齐基金等场内标的，按 code 去重。
pub async fn search(state: &AppState, q: &str, limit: i64) -> Vec<Value> {
    let q = q.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out: Vec<Value> = Vec::new();
    for r in pstore::search_stock_list(state, q, limit)
        .await
        .unwrap_or_default()
    {
        let code = row_s(&r, "code");
        if crate::codes::is_bj_code(&code) {
            continue;
        }
        seen.insert(code.clone());
        out.push(json!({"code": code, "name": row_s(&r, "name"), "kind": "stock"}));
    }
    for r in smartbox(state, q, limit).await {
        let code = r["code"].as_str().unwrap_or("").to_string();
        if seen.insert(code) {
            out.push(r);
        }
        if limit >= 0 && out.len() as i64 >= limit {
            break;
        }
    }
    if limit >= 0 {
        out.truncate(limit.max(0) as usize);
    }
    out
}

pub async fn kline(state: &AppState, code: &str) -> Vec<RowMap> {
    let rows = store::get_kline(&state.db, code, "19000101", "21000101")
        .await
        .unwrap_or_default();
    if !rows.is_empty() {
        return rows;
    }
    let end = crate::time::now_cn().date_naive();
    let _ = store::ensure_kline_tx(
        &state.http,
        &state.db,
        state.ths.as_ref(),
        Some(&state.config.tdx),
        code,
        end - chrono::Duration::days(400),
        end,
    )
    .await;
    store::get_kline(&state.db, code, "19000101", "21000101")
        .await
        .unwrap_or_default()
}

pub async fn latest_close(state: &AppState, code: &str) -> Option<RowMap> {
    kline(state, code).await.pop()
}

pub fn effective_shares(pos: &RowMap) -> f64 {
    row_f(pos, "shares") + row_opt_f(pos, "frac_shares").unwrap_or(0.0)
}

/// 拆分有效份额为整数 shares + 小数 frac_shares（对齐 portfolio_actions.split_effective）。
pub fn split_effective(eff: f64) -> (i64, f64) {
    if eff <= 0.0 {
        return (0, 0.0);
    }
    let mut whole = (eff + 1e-9).trunc() as i64;
    let mut frac = crate::modules::common::py_round(eff - whole as f64, 6);
    if frac >= 1.0 - 1e-6 {
        whole += 1;
        frac = 0.0;
    }
    if frac < 0.0 {
        frac = 0.0;
    }
    (whole, frac)
}

pub async fn series_of(
    state: &AppState,
    codes: &[String],
) -> std::collections::HashMap<String, crate::adjust::FactorSeries> {
    let uniq: Vec<String> = codes.iter().filter(|c| !c.is_empty()).cloned().collect();
    crate::store::load_factor_series(&state.db, &uniq)
        .await
        .unwrap_or_default()
}

/// 除权时按因子比例调整持仓份额与成本；返回是否发生调整（就地更新 pos）。
pub async fn adjust_position_shares(
    state: &AppState,
    pid: i64,
    pos: &mut RowMap,
    date_: &str,
    series: Option<&crate::adjust::FactorSeries>,
) -> AppResult<bool> {
    let Some(series) = series else {
        return Ok(false);
    };
    if series.is_empty() {
        return Ok(false);
    }
    let last_date = row_s(pos, "last_date");
    if last_date.is_empty() || date_.is_empty() || date_ <= last_date.as_str() {
        return Ok(false);
    }
    let f_old = series.at(&last_date);
    let f_new = series.at(date_);
    if f_old <= 0.0 || f_new <= f_old + 1e-9 {
        return Ok(false);
    }
    let eff_old = effective_shares(pos);
    if eff_old <= 1e-9 {
        return Ok(false);
    }
    let eff_new = eff_old * (f_new / f_old);
    let (new_shares, new_frac) = split_effective(eff_new);
    let old_shares = row_i(pos, "shares");
    let old_frac = row_opt_f(pos, "frac_shares").unwrap_or(0.0);
    let old_cost = row_opt_f(pos, "avg_cost").unwrap_or(0.0);
    let avg_cost = if eff_new > 0.0 {
        crate::modules::common::py_round(old_cost * eff_old / eff_new, 4)
    } else {
        old_cost
    };
    if new_shares == old_shares
        && (new_frac - old_frac).abs() <= 1e-9
        && (avg_cost - old_cost).abs() <= 1e-12
    {
        return Ok(false);
    }
    let code = row_s(pos, "code");
    let name = row_s(pos, "name");
    let kind = row_s(pos, "kind");
    pstore::upsert_position(
        state, pid, &code, &name, &kind, new_shares, avg_cost, new_frac,
    )
    .await?;
    pos.insert("shares".into(), json!(new_shares));
    pos.insert("frac_shares".into(), json!(new_frac));
    pos.insert("avg_cost".into(), json!(avg_cost));
    Ok(true)
}

pub async fn update_position_price(
    state: &AppState,
    pid: i64,
    pos: &mut RowMap,
    price: f64,
    date_: &str,
    series: Option<&crate::adjust::FactorSeries>,
) -> AppResult<bool> {
    let adjusted = adjust_position_shares(state, pid, pos, date_, series).await?;
    let code = row_s(pos, "code");
    pstore::set_position_price(state, pid, &code, Some(price), Some(date_)).await?;
    pos.insert("last_price".into(), json!(price));
    pos.insert("last_date".into(), json!(date_));
    Ok(adjusted)
}

pub async fn close_on(state: &AppState, code: &str, date: &str) -> Option<f64> {
    let mut rows = store::get_kline(&state.db, code, date, date)
        .await
        .unwrap_or_default();
    if rows.is_empty() {
        let d = crate::time::parse_ymd(date).unwrap_or_else(|| crate::time::now_cn().date_naive());
        let _ = store::ensure_kline_tx(
            &state.http,
            &state.db,
            state.ths.as_ref(),
            Some(&state.config.tdx),
            code,
            d,
            d,
        )
        .await;
        rows = store::get_kline(&state.db, code, date, date)
            .await
            .unwrap_or_default();
    }
    rows.last().map(|r| row_f(r, "close"))
}

pub fn valid_code(code: &str) -> Result<String, AppError> {
    let code = code.trim();
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return Err(AppError::bad_request("代码需为 6 位数字"));
    }
    if crate::codes::is_bj_code(code) {
        return Err(AppError::bad_request(crate::codes::BJ_REJECT));
    }
    Ok(code.to_string())
}

/// 返回 (成交价, 成交日)。优先日期+收盘价；无日期取最新交易日的收盘。
pub async fn resolve_price(
    state: &AppState,
    code: &str,
    date: Option<&str>,
    price: Option<f64>,
) -> Result<(f64, String), AppError> {
    let date = date.filter(|d| !d.is_empty());
    if let Some(p) = price.filter(|p| *p > 0.0) {
        if let Some(d) = date {
            return Ok((round4(p), d.to_string()));
        }
        let last = latest_close(state, code).await.ok_or_else(|| {
            AppError::bad_request("该标的无本地K线且抓取失败，请先在『数据』页补齐")
        })?;
        return Ok((round4(p), row_s(&last, "date")));
    }
    if let Some(d) = date {
        let Some(close) = close_on(state, code, d).await else {
            return Err(AppError::bad_request(format!(
                "{d} 无收盘数据（可能非交易日或未上市）"
            )));
        };
        return Ok((round4(close), d.to_string()));
    }
    let last = latest_close(state, code)
        .await
        .ok_or_else(|| AppError::bad_request("该标的无本地K线且抓取失败，请先在『数据』页补齐"))?;
    Ok((round4(row_f(&last, "close")), row_s(&last, "date")))
}

pub fn resolve_shares(
    shares: Option<i64>,
    amount: Option<f64>,
    price: f64,
    side: &str,
) -> Result<i64, AppError> {
    if let Some(s) = shares {
        if s <= 0 {
            return Err(AppError::bad_request("股数需为正整数"));
        }
        if s % LOT != 0 {
            return Err(AppError::bad_request(format!(
                "A股与场内基金须按 {LOT} 股/份的整数倍成交"
            )));
        }
    }
    let mut sh = shares.unwrap_or(0);
    if let Some(amt) = amount.filter(|a| *a > 0.0) {
        sh = ((amt / (price * LOT as f64 * (1.0 + FEE_RATE))) as i64) * LOT;
    }
    if side == "sell" {
        if amount.is_some() {
            return Err(AppError::bad_request("卖出请按股数，不支持金额"));
        }
        if sh <= 0 {
            return Err(AppError::bad_request("请输入卖出股数"));
        }
    }
    if sh <= 0 {
        return Err(AppError::bad_request(format!(
            "金额过小不足以买入 1 手（{LOT} 股/份）"
        )));
    }
    Ok(sh)
}

pub fn fee(side: &str, kind: &str, amount: f64) -> f64 {
    let mut fee = amount * FEE_RATE;
    if side == "sell" && kind == "stock" {
        fee += amount * STAMP_RATE;
    }
    round2(fee)
}

/// 给缺失现价的持仓补最新收盘价；返回组合最新持仓日。
pub async fn mark_prices(state: &AppState, pid: i64, positions: &mut [RowMap]) -> Option<String> {
    let need: Vec<String> = positions
        .iter()
        .filter(|p| row_opt_f(p, "last_price").is_none())
        .map(|p| row_s(p, "code"))
        .collect();
    let series_map = if need.is_empty() {
        Default::default()
    } else {
        series_of(state, &need).await
    };
    let mut newest: Option<String> = None;
    for pos in positions.iter_mut() {
        if row_opt_f(pos, "last_price").is_none() {
            let code = row_s(pos, "code");
            if let Some(last) = latest_close(state, &code).await {
                let close = row_f(&last, "close");
                let date = row_s(&last, "date");
                let _ = update_position_price(state, pid, pos, close, &date, series_map.get(&code))
                    .await;
            }
        }
        if let Some(d) = pos.get("last_date").and_then(Value::as_str) {
            if !d.is_empty() && newest.as_deref().map(|n| d > n).unwrap_or(true) {
                newest = Some(d.to_string());
            }
        }
    }
    newest
}

pub fn positions_value(positions: &[RowMap]) -> f64 {
    round2(
        positions
            .iter()
            .map(|p| {
                effective_shares(p)
                    * row_opt_f(p, "last_price")
                        .or_else(|| row_opt_f(p, "avg_cost"))
                        .unwrap_or(0.0)
            })
            .sum::<f64>(),
    )
}

/// 按指定日期收盘价估算持仓市值；当日无 K 线时退回最新价。
pub async fn positions_value_at(state: &AppState, positions: &[RowMap], date: &str) -> f64 {
    let mut total = 0.0;
    for p in positions {
        let mut price = row_opt_f(p, "last_price")
            .or_else(|| row_opt_f(p, "avg_cost"))
            .unwrap_or(0.0);
        let d = row_s(p, "last_date");
        if d != date {
            let code = row_s(p, "code");
            let rows = store::get_kline(&state.db, &code, date, date)
                .await
                .unwrap_or_default();
            if let Some(last) = rows.last() {
                price = row_f(last, "close");
            }
        }
        total += effective_shares(p) * price;
    }
    round2(total)
}

pub fn metrics(nav_rows: &[RowMap], capital: f64, trades: &[RowMap]) -> Map<String, Value> {
    let nav = nav_rows.last().map(|r| row_f(r, "nav")).unwrap_or(capital);
    let mut peak = capital;
    let mut mdd = 0.0f64;
    for r in nav_rows {
        let n = row_f(r, "nav");
        peak = peak.max(n);
        if peak > 0.0 {
            mdd = mdd.max((peak - n) / peak * 100.0);
        }
    }
    let sells: Vec<&RowMap> = trades
        .iter()
        .filter(|t| row_s(t, "side") == "sell" && !t.get("pnl").map(Value::is_null).unwrap_or(true))
        .collect();
    let wins = sells.iter().filter(|t| row_f(t, "pnl") > 0.0).count();
    let realized: f64 = sells.iter().map(|t| row_f(t, "pnl")).sum();
    Map::from_iter([
        ("nav".to_string(), json!(round2(nav))),
        ("total_pnl".to_string(), json!(round2(nav - capital))),
        (
            "ret_pct".to_string(),
            json!(if capital != 0.0 {
                round2((nav / capital - 1.0) * 100.0)
            } else {
                0.0
            }),
        ),
        ("max_drawdown".to_string(), json!(round2(mdd))),
        ("realized".to_string(), json!(round2(realized))),
        (
            "unrealized".to_string(),
            json!(round2(nav - capital - realized)),
        ),
        ("sell_count".to_string(), json!(sells.len())),
        ("win_sells".to_string(), json!(wins)),
        (
            "win_rate".to_string(),
            if sells.is_empty() {
                Value::Null
            } else {
                json!(round2(wins as f64 * 100.0 / sells.len() as f64))
            },
        ),
    ])
}

/// 组合详情快照：`{portfolio, positions, trades, nav_curve, capital}`。
pub async fn snapshot(state: &AppState, pid: i64) -> AppResult<Value> {
    let Some(s) = pstore::get_portfolio(state, pid).await? else {
        return Ok(json!({"portfolio": null}));
    };
    let mut positions = pstore::get_positions(state, pid).await?;
    let trades = pstore::get_trades(state, pid).await?;
    let newest = mark_prices(state, pid, &mut positions).await;
    let capital = row_f(&s, "capital");
    let cash = row_f(&s, "cash");
    let pos_value = positions_value(&positions);
    let nav = round2(cash + pos_value);
    if let Some(d) = &newest {
        pstore::save_nav(state, pid, d, nav, round2(cash), pos_value).await?;
    }
    let nav_rows = pstore::get_nav(state, pid).await?;
    let m = metrics(&nav_rows, capital, &trades);
    let total = nav;

    let mut positions_view: Vec<Value> = Vec::new();
    for p in &positions {
        let avg = row_opt_f(p, "avg_cost").unwrap_or(0.0);
        let cur = row_opt_f(p, "last_price").unwrap_or(avg);
        let eff = effective_shares(p);
        let mv = round2(eff * cur);
        let pnl = round2((cur - avg) * eff);
        positions_view.push(json!({
            "code": row_s(p, "code"),
            "name": row_s(p, "name"),
            "kind": row_s(p, "kind"),
            "shares": p.get("shares").cloned().unwrap_or(Value::Null),
            "frac_shares": round_to(row_opt_f(p, "frac_shares").unwrap_or(0.0), 6),
            "effective_shares": round_to(eff, 6),
            "avg_cost": round4(avg),
            "last_price": cur,
            "last_date": p.get("last_date").cloned().unwrap_or(Value::Null),
            "market_value": mv,
            "pnl": pnl,
            "pnl_pct": if avg != 0.0 { round2((cur / avg - 1.0) * 100.0) } else { 0.0 },
            "weight_pct": if total != 0.0 { round2(mv / total * 100.0) } else { 0.0 },
        }));
    }

    let mut pf = s.clone();
    pf.insert("cash".into(), json!(round2(cash)));
    pf.insert("position_value".into(), json!(pos_value));
    pf.insert("nav".into(), json!(nav));
    pf.insert("position_count".into(), json!(positions_view.len()));
    for (k, v) in m {
        pf.insert(k, v);
    }

    let nav_curve: Vec<Value> = nav_rows
        .iter()
        .map(|r| json!({"date": row_s(r, "date"), "nav": round2(row_f(r, "nav"))}))
        .collect();
    Ok(json!({
        "portfolio": pf,
        "positions": positions_view,
        "trades": trades,
        "nav_curve": nav_curve,
        "capital": capital,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_rules() {
        assert_eq!(kind_of("510300"), "fund");
        assert_eq!(kind_of("159915"), "fund");
        assert_eq!(kind_of("161725"), "fund");
        assert_eq!(kind_of("600000"), "stock");
        assert_eq!(kind_of("110043"), "stock");
    }

    #[test]
    fn symbols() {
        assert_eq!(symbol("600000"), "sh600000");
        assert_eq!(symbol("510300"), "sh510300");
        assert_eq!(symbol("110043"), "sh110043");
        assert_eq!(symbol("000001"), "sz000001");
        assert_eq!(symbol("830799"), "");
    }

    #[test]
    fn name_cleaning() {
        assert_eq!(clean_name(None), "我的组合");
        assert_eq!(clean_name(Some("  ")), "我的组合");
        assert_eq!(clean_name(Some(" 我的 ")), "我的");
        let long: String = "组".repeat(40);
        assert_eq!(clean_name(Some(&long)).chars().count(), 30);
    }

    #[test]
    fn shares_rules() {
        assert!(resolve_shares(Some(0), None, 10.0, "buy").is_err());
        assert!(resolve_shares(Some(150), None, 10.0, "buy").is_err());
        assert_eq!(resolve_shares(Some(200), None, 10.0, "buy").unwrap(), 200);
        assert_eq!(
            resolve_shares(None, Some(10_000.0), 10.0, "buy").unwrap(),
            900
        );
        assert!(resolve_shares(None, Some(10_000.0), 10.0, "sell").is_err());
        assert!(resolve_shares(Some(100), None, 10.0, "sell").is_ok());
        assert!(resolve_shares(None, Some(1.0), 10_000.0, "buy").is_err());
    }

    #[test]
    fn fees() {
        assert_eq!(fee("buy", "stock", 10_000.0), 2.5);
        assert_eq!(fee("sell", "stock", 10_000.0), 7.5);
        assert_eq!(fee("sell", "fund", 10_000.0), 2.5);
    }

    #[test]
    fn unicode_escapes() {
        assert_eq!(decode_unicode_escapes("\\u8d35\\u5dde"), "贵州");
        assert_eq!(decode_unicode_escapes("Apple"), "Apple");
        assert_eq!(decode_unicode_escapes("\\uZZZZ"), "\\uZZZZ");
    }

    #[test]
    fn metrics_basic() {
        let nav_rows = vec![
            Map::from_iter([("nav".to_string(), json!(100.0))]),
            Map::from_iter([("nav".to_string(), json!(120.0))]),
            Map::from_iter([("nav".to_string(), json!(90.0))]),
        ];
        let trades = vec![
            Map::from_iter([
                ("side".to_string(), json!("sell")),
                ("pnl".to_string(), json!(10.0)),
            ]),
            Map::from_iter([
                ("side".to_string(), json!("sell")),
                ("pnl".to_string(), json!(-5.0)),
            ]),
            Map::from_iter([("side".to_string(), json!("buy"))]),
        ];
        let m = metrics(&nav_rows, 100.0, &trades);
        assert_eq!(m["nav"], json!(90.0));
        assert_eq!(m["total_pnl"], json!(-10.0));
        assert_eq!(m["max_drawdown"], json!(25.0));
        assert_eq!(m["realized"], json!(5.0));
        assert_eq!(m["sell_count"], json!(2));
        assert_eq!(m["win_sells"], json!(1));
        assert_eq!(m["win_rate"], json!(50.0));
    }
}
