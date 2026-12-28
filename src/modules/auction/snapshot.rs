//! 竞价快照装配：环比/量比/AQS 批量评分、市场环境、排序截断（`auction._assemble_items/_snapshot_all`）。
use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use super::aqs::{self, board_median, board_of, fv, median, price_features, value_f};
use super::store as astore;
use super::{day_snapshot, read_quality, SORT_KEYS};

/// 默认快照响应保留的表头/悬停/本地排序字段白名单（缺键不补 null）。
pub const TABLE_ITEM_FIELDS: [&str; 50] = [
    "code",
    "name",
    "price",
    "gap_pct",
    "vol",
    "amount",
    "turnover",
    "amount_mv_pct",
    "vol_vs5",
    "vol_vs5_n",
    "vol_vs5_prior",
    "vol_vs5_shrunk",
    "vol_vs5_low_conf",
    "vol_chg_pct",
    "amount_chg_pct",
    "gap_chg_pp",
    "prev_gap_pct",
    "ret_3d",
    "ret_5d",
    "ret_10d",
    "ret_20d",
    "excess_ret_5d",
    "dist_20d_high",
    "industry",
    "industry_gap_pct",
    "board_gap_pct",
    "gap_norm_pct",
    "aqs_score",
    "aqs_pct",
    "aqs_decile",
    "aqs_rank",
    "aqs_signal",
    "aqs_history",
    "aqs_risk",
    "aqs_risk_overheat",
    "aqs_risk_limitup",
    "aqs_risk_volatility",
    "aqs_risk_weakness",
    "aqs_max",
    "aqs_coverage",
    "aqs_filled_weight",
    "aqs_missing_dims",
    "aqs_rankable",
    "aqs_liquidity_ok",
    "aqs_tradable",
    "aqs_overheat_consensus",
    "aqs_overheat_reasons",
    "aqs_candidate",
    "aqs_candidate_blockers",
    "volatility_20d",
];

pub fn table_item(item: Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for k in TABLE_ITEM_FIELDS {
        if let Some(v) = item.get(k) {
            out.insert(k.to_string(), v.clone());
        }
    }
    out
}

fn round_to(x: f64, digits: i32) -> f64 {
    crate::modules::common::py_round(x, digits)
}
fn round2(x: f64) -> f64 {
    round_to(x, 2)
}
fn round4(x: f64) -> f64 {
    round_to(x, 4)
}

/// 环比百分比；昨日为 0 或缺昨日时返回 None。
fn chg(cur: Option<f64>, prev: Option<f64>) -> Option<f64> {
    let (cur, prev) = (cur?, prev?);
    if prev == 0.0 {
        return None;
    }
    Some(round2((cur / prev - 1.0) * 100.0))
}

fn opt(v: Option<f64>) -> Value {
    v.map(Value::from).unwrap_or(Value::Null)
}

fn merged(base: Value, extra: Value) -> Value {
    let mut m = match base {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if let Value::Object(e) = extra {
        for (k, v) in e {
            m.insert(k, v);
        }
    }
    Value::Object(m)
}

// ---------------------------------------------------------------- 市场环境
fn classify_cycle(
    zt: i64,
    dn: i64,
    seal_rate: f64,
    max_height: i64,
    amount_chg: Option<f64>,
) -> &'static str {
    if dn >= 12 || seal_rate < 55.0 || zt < 25 || amount_chg.map(|a| a <= -2000.0).unwrap_or(false)
    {
        return "退潮";
    }
    if zt >= 45 && seal_rate >= 65.0 && dn <= 6 && max_height >= 4 {
        return "主升";
    }
    if zt >= 35 && seal_rate >= 60.0 && dn <= 12 {
        return "发酵";
    }
    "震荡"
}

/// 前一交易日复盘环境（情绪周期/涨停跌停/封板率）；缺失时返回 None。
pub async fn market_env(state: &AppState, d: &str) -> Option<Value> {
    let prev = store::prev_trading_day(&state.db, d).await.ok().flatten()?;
    let ov = crate::modules::review::daily_overview(state, &prev)
        .await
        .ok()?;
    let zt = ov.get("zt_count")?.as_i64()?;
    let dt = ov.get("dt_count")?.as_i64()?;
    let seal = ov.get("seal_rate")?.as_f64()?;
    let height = ov.get("max_height")?.as_i64()?;
    let amount_chg = ov.get("amount_chg").and_then(Value::as_f64);
    let cycle = classify_cycle(zt, dt, seal, height, amount_chg);
    Some(json!({
        "date": prev,
        "cycle": cycle,
        "zt_count": ov.get("zt_count").cloned().unwrap_or(Value::Null),
        "zb_count": ov.get("zb_count").cloned().unwrap_or(Value::Null),
        "dt_count": ov.get("dt_count").cloned().unwrap_or(Value::Null),
        "seal_rate": ov.get("seal_rate").cloned().unwrap_or(Value::Null),
        "break_rate": ov.get("break_rate").cloned().unwrap_or(Value::Null),
        "max_height": ov.get("max_height").cloned().unwrap_or(Value::Null),
        "promotion_rate": ov.get("promotion_rate").cloned().unwrap_or(Value::Null),
        "amount": ov.get("amount").cloned().unwrap_or(Value::Null),
        "amount_chg": ov.get("amount_chg").cloned().unwrap_or(Value::Null),
    }))
}

// ---------------------------------------------------------------- 历史上下文
type Sum5 = HashMap<String, (i64, f64)>;

fn history_context(
    hist_days: &[String],
    hist: &[RowMap],
) -> (Option<String>, HashMap<String, RowMap>, Sum5) {
    let prev_date = hist_days.first().cloned();
    let mut prev_map: HashMap<String, RowMap> = HashMap::new();
    if let Some(pd) = &prev_date {
        for r in hist {
            if r.get("date").and_then(Value::as_str) == Some(pd.as_str()) {
                if let Some(code) = r.get("code").and_then(Value::as_str) {
                    prev_map.insert(code.to_string(), r.clone());
                }
            }
        }
    }
    let mut sum5: Sum5 = HashMap::new();
    for r in hist {
        let Some(code) = r.get("code").and_then(Value::as_str) else {
            continue;
        };
        let e = sum5.entry(code.to_string()).or_insert((0, 0.0));
        if let Some(v) = fv(r, "vol") {
            e.1 += v;
            e.0 += 1;
        }
    }
    (prev_date, prev_map, sum5)
}

async fn industry_map(state: &AppState, codes: &[String]) -> HashMap<String, String> {
    let mut seen = std::collections::HashSet::new();
    let uniq: Vec<String> = codes
        .iter()
        .filter(|c| !c.is_empty() && seen.insert((*c).clone()))
        .cloned()
        .collect();
    if uniq.is_empty() {
        return HashMap::new();
    }
    astore::get_stock_industry(state, &uniq)
        .await
        .unwrap_or_default()
}

// ---------------------------------------------------------------- 装配
#[allow(clippy::too_many_arguments)]
pub async fn assemble_items(
    _state: &AppState,
    d: &str,
    cur: &[RowMap],
    prev_date: Option<&str>,
    prev_map: &HashMap<String, RowMap>,
    sum5: &Sum5,
    klines: &HashMap<String, Vec<RowMap>>,
    industry_map: &HashMap<String, String>,
) -> Vec<RowMap> {
    let mut board_gaps: HashMap<&'static str, Vec<Option<f64>>> = HashMap::new();
    let mut industry_gaps: HashMap<String, Vec<Option<f64>>> = HashMap::new();
    for r in cur {
        let Some(gap) = fv(r, "gap_pct") else {
            continue;
        };
        let code = r.get("code").and_then(Value::as_str).unwrap_or("");
        board_gaps
            .entry(board_of(code))
            .or_default()
            .push(Some(gap));
        if let Some(ind) = industry_map.get(code) {
            industry_gaps
                .entry(ind.clone())
                .or_default()
                .push(Some(gap));
        }
    }
    let board_gap_med: HashMap<&str, Option<f64>> = board_gaps
        .iter()
        .map(|(k, vs)| (*k, board_median(vs)))
        .collect();
    let industry_gap_med: HashMap<String, Option<f64>> = industry_gaps
        .iter()
        .filter(|(_, vs)| vs.len() >= 3)
        .map(|(k, vs)| (k.clone(), board_median(vs)))
        .collect();

    let mut items: Vec<RowMap> = Vec::new();
    for r in cur {
        let code = r
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let p = prev_map.get(&code);
        let a = sum5.get(&code);
        let vol = fv(r, "vol");
        let avg5 = match a {
            Some((n, v)) if *n > 0 && *v > 0.0 => Some(v / *n as f64),
            _ => None,
        };
        let amt = fv(r, "amount");
        let fmv = fv(r, "float_mv");
        let ffmv = fv(r, "free_float_mv");
        let board = board_of(&code);
        let ind = industry_map.get(&code).cloned();

        let gap_raw = fv(r, "gap_pct");
        let prev_gap = p.and_then(|p| fv(p, "gap_pct"));
        let prev_vol = p.and_then(|p| fv(p, "vol"));
        let prev_amount = p.and_then(|p| fv(p, "amount"));

        let mut item = r.clone();
        item.insert(
            "amount_mv_pct".into(),
            opt(match (amt, fmv) {
                (Some(a), Some(m)) if m > 0.0 => Some(round4(a / m * 100.0)),
                _ => None,
            }),
        );
        item.insert(
            "amount_ffmv_pct".into(),
            opt(match (amt, ffmv) {
                (Some(a), Some(m)) if m > 0.0 => Some(round4(a / m * 100.0)),
                _ => None,
            }),
        );
        item.insert(
            "prev_date".into(),
            prev_date.map(Value::from).unwrap_or(Value::Null),
        );
        item.insert("prev_gap_pct".into(), opt(prev_gap));
        item.insert("prev_vol".into(), opt(prev_vol));
        item.insert("prev_amount".into(), opt(prev_amount));
        item.insert("vol_chg_pct".into(), opt(chg(vol, prev_vol)));
        item.insert("amount_chg_pct".into(), opt(chg(amt, prev_amount)));
        item.insert(
            "gap_chg_pp".into(),
            opt(match (gap_raw, prev_gap) {
                (Some(c), Some(pv)) => Some(round2(c - pv)),
                _ => None,
            }),
        );
        item.insert(
            "vol_vs5".into(),
            opt(match (vol, avg5) {
                (Some(v), Some(avg)) if avg != 0.0 => Some(round2(v / avg)),
                _ => None,
            }),
        );
        item.insert("vol_vs5_n".into(), json!(a.map(|(n, _)| *n).unwrap_or(0)));
        item.insert(
            "board_gap_pct".into(),
            opt(board_gap_med.get(board).copied().flatten()),
        );
        item.insert(
            "industry".into(),
            ind.clone().map(Value::from).unwrap_or(Value::Null),
        );
        item.insert(
            "industry_gap_pct".into(),
            opt(ind
                .as_ref()
                .and_then(|i| industry_gap_med.get(i).copied().flatten())),
        );
        for (k, v) in price_features(
            &code,
            &klines.get(&code).cloned().unwrap_or_default(),
            Some(d),
        ) {
            item.insert(k, v);
        }
        items.push(item);
    }

    // 相对同板/同行业强度：等所有 ret_5d 算完再取中位数。
    let mut board_rets: HashMap<&'static str, Vec<Option<f64>>> = HashMap::new();
    let mut ind_rets: HashMap<String, Vec<Option<f64>>> = HashMap::new();
    for it in &items {
        let Some(r5) = fv(it, "ret_5d") else { continue };
        let code = it.get("code").and_then(Value::as_str).unwrap_or("");
        board_rets.entry(board_of(code)).or_default().push(Some(r5));
        if let Some(ind) = it.get("industry").and_then(Value::as_str) {
            ind_rets.entry(ind.to_string()).or_default().push(Some(r5));
        }
    }
    let board_ret_med: HashMap<&str, Option<f64>> = board_rets
        .iter()
        .map(|(k, vs)| (*k, board_median(vs)))
        .collect();
    let ind_ret_med: HashMap<String, Option<f64>> = ind_rets
        .iter()
        .filter(|(_, vs)| vs.len() >= 3)
        .map(|(k, vs)| (k.clone(), board_median(vs)))
        .collect();
    for it in items.iter_mut() {
        let Some(r5) = fv(it, "ret_5d") else {
            it.insert("excess_ret_5d".into(), Value::Null);
            continue;
        };
        let ind = it
            .get("industry")
            .and_then(Value::as_str)
            .map(str::to_string);
        let med = match &ind {
            Some(i) if ind_ret_med.contains_key(i) => ind_ret_med.get(i).copied().flatten(),
            _ => {
                let code = it.get("code").and_then(Value::as_str).unwrap_or("");
                board_ret_med.get(board_of(code)).copied().flatten()
            }
        };
        it.insert("excess_ret_5d".into(), opt(med.map(|m| round4(r5 - m))));
    }

    aqs::aqs_v2_batch(&mut items, aqs::NEUTRAL_FILL);
    items
}

// ---------------------------------------------------------------- 完整快照
/// 构建某日完整快照（不排序、不截断）。
pub async fn snapshot_all(state: &AppState, d: &str) -> AppResult<Value> {
    let all_dates = astore::call_auction_dates(state).await?;
    let cur = astore::call_auction_rows(state, d).await?;
    let quality = read_quality(state, d).await;
    let mut stamps: Vec<String> = cur
        .iter()
        .filter_map(|r| {
            r.get("captured_at")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    stamps.sort();
    let base = json!({
        "date": d,
        "quality": quality,
        "ts_min": stamps.first().cloned(),
        "ts_max": stamps.last().cloned(),
    });
    let empty_stats = json!({
        "count": 0, "avg_gap": null, "gap_up": 0, "gap_down": 0,
        "total_amount": 0.0, "total_vol": 0.0,
    });
    if cur.is_empty() {
        let env = market_env(state, d).await;
        return Ok(merged(
            base,
            json!({
                "prev_date": null, "avg5_dates": [], "captured_at": null,
                "items": [], "total": 0, "source": "none", "stats": empty_stats,
                "market_env": env,
            }),
        ));
    }

    let hist_days = aqs::history_days(&all_dates, d, 5);
    let hist = astore::call_auction_rows_for_dates(state, &hist_days).await?;
    let (prev_date, prev_map, sum5) = history_context(&hist_days, &hist);

    let all_kline_dates = astore::get_kline_dates(state, Some(200)).await?;
    let before: Vec<String> = all_kline_dates
        .into_iter()
        .filter(|x| x.as_str() < d)
        .collect();
    let kline_dates: Vec<String> = before[before.len().saturating_sub(30)..].to_vec();
    let codes: Vec<String> = cur
        .iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    let klines = if kline_dates.is_empty() || codes.is_empty() {
        HashMap::new()
    } else {
        let maps = crate::store::get_klines_many_adjust(
            &state.db,
            &codes,
            &kline_dates[0],
            kline_dates.last().map(String::as_str).unwrap_or(""),
            "qfq",
        )
        .await?;
        let mut out: HashMap<String, Vec<RowMap>> = HashMap::new();
        for (c, m) in maps {
            if !m.is_empty() {
                out.insert(c, m.into_values().collect());
            }
        }
        out
    };
    let industry_map = industry_map(state, &codes).await;
    let items = assemble_items(
        state,
        d,
        &cur,
        prev_date.as_deref(),
        &prev_map,
        &sum5,
        &klines,
        &industry_map,
    )
    .await;

    let gaps: Vec<f64> = cur.iter().filter_map(|r| fv(r, "gap_pct")).collect();
    let stats = json!({
        "count": cur.len(),
        "avg_gap": if gaps.is_empty() { Value::Null } else { json!(round2(gaps.iter().sum::<f64>() / gaps.len() as f64)) },
        "gap_up": gaps.iter().filter(|g| **g > 0.0).count(),
        "gap_down": gaps.iter().filter(|g| **g < 0.0).count(),
        "total_amount": cur.iter().filter_map(|r| fv(r, "amount")).sum::<f64>(),
        "total_vol": cur.iter().filter_map(|r| fv(r, "vol")).sum::<f64>(),
    });
    let mut avg5_dates = hist_days;
    avg5_dates.reverse();
    let env = market_env(state, d).await;
    let captured_at = stamps.last().cloned();
    Ok(merged(
        base,
        json!({
            "prev_date": prev_date,
            "avg5_dates": avg5_dates,
            "captured_at": captured_at,
            "items": items,
            "total": items.len(),
            "source": "snapshot",
            "stats": stats,
            "market_env": env,
        }),
    ))
}

/// 读当日快照并按 key 排序/截断。
pub async fn snapshot(
    state: &AppState,
    date_: &str,
    sort: &str,
    limit: i64,
    order: &str,
    detail: bool,
) -> AppResult<Value> {
    let all_dates = astore::call_auction_dates(state).await?;
    let d = if !date_.is_empty() {
        date_.to_string()
    } else {
        all_dates
            .last()
            .cloned()
            .unwrap_or_else(crate::time::today_ymd)
    };
    let full = day_snapshot(state, &d).await?;
    let items: Vec<Map<String, Value>> = full
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .collect();
    let key = if SORT_KEYS.contains(&sort) {
        sort
    } else {
        "gap_pct"
    };
    let desc = if order != "asc" {
        key != "code" && key != "name"
    } else {
        false
    };
    let items = aqs::sort_items(items, key, desc);
    let raw_cap = if limit == 0 { 300 } else { limit };
    let cap = raw_cap.clamp(1, 6000) as usize;
    let mut out = full;
    let rows: Vec<Value> = items
        .into_iter()
        .take(cap)
        .map(|m| {
            if detail {
                Value::Object(m)
            } else {
                Value::Object(table_item(m))
            }
        })
        .collect();
    out["items"] = Value::Array(rows);
    Ok(out)
}

/// 供测试：有限浮点提取（与 `_f` 一致）。
pub fn finite(v: Option<&Value>) -> Option<f64> {
    value_f(v)
}

/// 供测试：5 日样本聚合。
pub fn sum5_of(rows: &[RowMap]) -> Sum5 {
    let (_, _, s) = history_context(&[], rows);
    s
}

/// 供测试：截面中位数。
pub fn median_of(xs: Vec<f64>) -> Option<f64> {
    median(xs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pairs: &[(&str, Value)]) -> RowMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn change_requires_nonzero_base() {
        assert_eq!(chg(Some(110.0), Some(100.0)), Some(10.0));
        assert_eq!(chg(Some(1.0), Some(0.0)), None);
        assert_eq!(chg(None, Some(1.0)), None);
    }

    #[test]
    fn cycle_classification() {
        assert_eq!(classify_cycle(30, 3, 70.0, 3, None), "震荡");
        assert_eq!(classify_cycle(50, 2, 70.0, 5, None), "主升");
        assert_eq!(classify_cycle(36, 5, 61.0, 2, None), "发酵");
        assert_eq!(classify_cycle(20, 0, 80.0, 2, None), "退潮");
        assert_eq!(classify_cycle(40, 3, 70.0, 3, Some(-2500.0)), "退潮");
    }

    #[test]
    fn history_context_prev_and_average() {
        let hist = vec![
            row(&[
                ("date", json!("20261223")),
                ("code", json!("600000")),
                ("vol", json!(10.0)),
            ]),
            row(&[
                ("date", json!("20261222")),
                ("code", json!("600000")),
                ("vol", json!(20.0)),
            ]),
            row(&[
                ("date", json!("20261223")),
                ("code", json!("000001")),
                ("vol", json!(5.0)),
            ]),
        ];
        let days = vec!["20261223".to_string(), "20261222".to_string()];
        let (prev, prev_map, sum5) = history_context(&days, &hist);
        assert_eq!(prev.as_deref(), Some("20261223"));
        assert_eq!(prev_map.len(), 2);
        assert_eq!(sum5.get("600000"), Some(&(2, 30.0)));
        assert_eq!(sum5.get("000001"), Some(&(1, 5.0)));
    }

    #[test]
    fn median_helper() {
        assert_eq!(median_of(vec![3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median_of(vec![]), None);
    }

    #[test]
    fn table_item_projects_whitelist_without_filling_missing() {
        let internal = [
            "date",
            "pre_close",
            "float_mv",
            "free_float_mv",
            "volume_ratio",
            "captured_at",
            "amount_ffmv_pct",
            "prev_date",
            "prev_vol",
            "prev_amount",
            "ret_1d",
            "close_vs_ma5",
            "limit_up_streak",
            "volatility_10d",
            "kline_n",
            "aqs_score_raw",
            "aqs_signal_max",
            "aqs_signal_filled",
            "aqs_signal_scored",
            "aqs_history_max",
            "aqs_history_filled",
            "aqs_history_scored",
            "aqs_neutral_fill",
            "aqs_risk_coverage",
            "aqs_limit_pct",
            "aqs_limit_price",
            "aqs_open_limit_up",
            "aqs_st",
        ];
        for f in internal {
            assert!(!TABLE_ITEM_FIELDS.contains(&f), "{f} 不应在白名单");
        }
        let mut item = Map::new();
        item.insert("code".into(), json!("600000"));
        item.insert("gap_pct".into(), json!(5.0));
        item.insert("aqs_score".into(), json!(72.5));
        item.insert("aqs_score_raw".into(), json!(72.5));
        item.insert("captured_at".into(), json!("20260106092500"));
        let out = table_item(item);
        assert_eq!(out.get("code"), Some(&json!("600000")));
        assert_eq!(out.get("aqs_score"), Some(&json!(72.5)));
        assert!(!out.contains_key("aqs_score_raw"));
        assert!(!out.contains_key("captured_at"));
        assert!(!out.contains_key("name"));

        let mut minimal = Map::new();
        minimal.insert("code".into(), json!("600000"));
        minimal.insert("gap_pct".into(), json!(1.0));
        minimal.insert("aqs_score_raw".into(), json!(50.0));
        let only = table_item(minimal);
        assert_eq!(only.len(), 2);
        assert!(!only.contains_key("aqs_score"));
    }

    #[tokio::test]
    async fn snapshot_projection_detail_sort_and_limit() {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("oneday-auction-snap-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let url = format!("sqlite:///{}", dir.join("test.db").display());
        let cfg = crate::config::Config::for_test(&dir, url);
        let state = AppState::new(cfg).await.unwrap();
        crate::store::save_trade_calendar(
            &state.db,
            &["20260105".to_string(), "20260106".to_string()],
            1,
        )
        .await
        .unwrap();
        let d = "20260106";
        for (code, gap, amount) in [("600000", 5.0, 1000.0), ("600001", 3.0, 5000.0)] {
            let mut row = RowMap::new();
            row.insert("date".into(), json!(d));
            row.insert("code".into(), json!(code));
            row.insert("name".into(), json!("测试"));
            row.insert("price".into(), json!(10.5));
            row.insert("pre_close".into(), json!(10.0));
            row.insert("gap_pct".into(), json!(gap));
            row.insert("vol".into(), json!(100.0));
            row.insert("amount".into(), json!(amount));
            row.insert("float_mv".into(), json!(1e9));
            row.insert("free_float_mv".into(), json!(1e9));
            row.insert("turnover".into(), json!(0.5));
            row.insert("volume_ratio".into(), json!(1.2));
            row.insert("captured_at".into(), json!(format!("{d}092500")));
            astore::save_call_auction_snapshot(&state, &[row])
                .await
                .unwrap();
        }
        let slim = snapshot(&state, d, "amount_ffmv_pct", 2, "desc", false)
            .await
            .unwrap();
        let items = slim["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        // 按未返回字段 amount_ffmv_pct 排序仍有效（默认裁剪前排序）
        assert_eq!(items[0]["code"], "600001");
        assert!(items[0].get("aqs_score_raw").is_none());
        assert!(items[0].get("date").is_none());
        assert!(items[0].get("free_float_mv").is_none());

        let full = snapshot(&state, d, "amount_ffmv_pct", 2, "desc", true)
            .await
            .unwrap();
        let full_items = full["items"].as_array().unwrap();
        assert_eq!(full_items[0]["code"], "600001");
        assert!(full_items[0].get("aqs_score_raw").is_some());
        assert_eq!(full_items[0]["date"], d);

        let limited = snapshot(&state, d, "gap_pct", 1, "desc", false)
            .await
            .unwrap();
        let arr = limited["items"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["code"], "600000");
        assert_eq!(limited["total"], 2);
    }
}
