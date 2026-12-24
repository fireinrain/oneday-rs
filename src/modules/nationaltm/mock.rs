//! 国家队 ETL 的 Mock 合成数据与样品数据检测/清理（对齐 `app/nationaltm/fetch.py` 的 mock 段）。
use chrono::{Datelike, Duration as ChronoDuration};
use rand::Rng;
use serde_json::{json, Value};

use crate::db::{self, DbVal, RowMap};
use crate::error::AppResult;
use crate::state::AppState;

/// 仅出现在 mock 合成数据里的持有人名称片段。
pub const MOCK_HOLDER_MARKERS: [&str; 3] = ["一一一组合", "一六零三组合", "一零零二组合"];

pub const MOCK_HOLDERS: [(&str, &str); 8] = [
    ("中央汇金资产管理有限责任公司", "中央汇金"),
    ("中国证券金融股份有限公司", "证金公司"),
    ("全国社保基金一一一组合", "社保111"),
    ("全国社保基金四九组合", "社保49"),
    ("基本养老保险基金一六零三组合", "养老1603"),
    ("基本养老保险基金一零零二组合", "养老1002"),
    ("国新投资有限公司", "国新投资"),
    ("国家集成电路产业投资基金", "国家集成电路"),
];

pub const MOCK_STOCKS: [(&str, &str); 15] = [
    ("600000", "浦发银行"),
    ("601398", "工商银行"),
    ("601288", "农业银行"),
    ("601939", "建设银行"),
    ("601857", "中国石油"),
    ("600028", "中国石化"),
    ("600036", "招商银行"),
    ("601318", "中国平安"),
    ("600519", "贵州茅台"),
    ("000001", "平安银行"),
    ("000858", "五粮液"),
    ("000333", "美的集团"),
    ("300750", "宁德时代"),
    ("688599", "天合光能"),
    ("600900", "长江电力"),
];

fn py_round(x: f64, digits: i32) -> f64 {
    super::engine::py_round(x, digits)
}

/// 生成合成股东数据（含 TOP10 / TOP10_FLOAT 两种口径，对齐 `_mock_generate_shareholders`）。
pub fn mock_generate_shareholders(codes: &[String], count_per_stock: usize) -> Vec<RowMap> {
    let mut rng = rand::thread_rng();
    let mut rows: Vec<RowMap> = Vec::new();
    let periods = ["20241231", "20250331", "20250630", "20250930", "20251231"];
    let ann_map = [
        ("20241231", "20250328"),
        ("20250331", "20250425"),
        ("20250630", "20250728"),
        ("20250930", "20251025"),
        ("20251231", "20260327"),
    ];
    let take = (count_per_stock * 3).min(codes.len());
    for code in codes.iter().take(take) {
        let max_n = 4usize.min(MOCK_HOLDERS.len());
        let n_holders = rng.gen_range(1..=max_n);
        let mut idxs: Vec<usize> = (0..MOCK_HOLDERS.len()).collect();
        for i in (1..idxs.len()).rev() {
            let j = rng.gen_range(0..=i);
            idxs.swap(i, j);
        }
        let selected = &idxs[..n_holders];
        for &hi in selected {
            let holder_name = MOCK_HOLDERS[hi].0;
            let mut prev_hold = 0.0f64;
            for period in periods {
                let hold = py_round(rng.gen_range(100.0..5000.0), 2);
                let chg = if prev_hold > 0.0 {
                    py_round(hold - prev_hold, 2)
                } else {
                    py_round(hold, 2)
                };
                let ratio = py_round(hold / rng.gen_range(50000.0..200000.0) * 100.0, 4);
                let rank = rng.gen_range(1..=10);
                let ann_date = ann_map
                    .iter()
                    .find(|(p, _)| *p == period)
                    .map(|(_, a)| *a)
                    .unwrap_or("");
                for report_type in ["TOP10", "TOP10_FLOAT"] {
                    let mut m = RowMap::new();
                    m.insert("ts_code".into(), Value::from(code.as_str()));
                    m.insert("ann_date".into(), Value::from(ann_date));
                    m.insert("end_date".into(), Value::from(period));
                    m.insert("report_type".into(), Value::from(report_type));
                    m.insert("holder_name".into(), Value::from(holder_name));
                    m.insert("hold_amount".into(), json!(hold));
                    m.insert("hold_ratio".into(), json!(ratio));
                    m.insert("chg_amount".into(), json!(chg));
                    m.insert("rank".into(), json!(rank));
                    rows.push(m);
                }
                prev_hold = hold;
            }
        }
    }
    rows
}

/// 生成合成日K线数据（近 3 年工作日，对齐 `_mock_generate_market_data`）。
pub fn mock_generate_market_data(codes: &[String]) -> Vec<RowMap> {
    let mut rng = rand::thread_rng();
    let mut rows: Vec<RowMap> = Vec::new();
    let today = crate::time::now_cn().date_naive();
    for code in codes.iter().take(30) {
        let mut base_price = py_round(rng.gen_range(5.0..50.0), 2);
        let mut d = today - ChronoDuration::days(365 * 3);
        while d < today {
            if d.weekday().num_days_from_monday() < 5 {
                let change: f64 = rng.gen_range(-0.05..0.05);
                let o = py_round(base_price * (1.0 + rng.gen_range(-0.02..0.02)), 2);
                let c = py_round(base_price * (1.0 + change), 2);
                let up: f64 = rng.gen_range(0.0..0.02);
                let dn: f64 = rng.gen_range(0.0..0.02);
                let h = py_round(o.max(c) * (1.0 + up.abs()), 2);
                let l = py_round(o.min(c) * (1.0 - dn.abs()), 2);
                let vol = py_round(rng.gen_range(1e6..1e8), 0);
                let amt = py_round(vol * rng.gen_range(8.0..15.0), 0);
                let mut m = RowMap::new();
                m.insert("ts_code".into(), Value::from(code.as_str()));
                m.insert(
                    "trade_date".into(),
                    Value::from(d.format("%Y%m%d").to_string()),
                );
                m.insert("open".into(), json!(o));
                m.insert("close".into(), json!(c));
                m.insert("high".into(), json!(h));
                m.insert("low".into(), json!(l));
                m.insert("volume".into(), json!(vol));
                m.insert("amount".into(), json!(amt));
                rows.push(m);
                base_price = c;
            }
            d += ChronoDuration::days(1);
        }
    }
    rows
}

/// 生成合成基本面数据（对齐 `_mock_generate_fundamentals`）。
pub fn mock_generate_fundamentals(codes: &[String]) -> Vec<RowMap> {
    let mut rng = rand::thread_rng();
    let mut rows: Vec<RowMap> = Vec::new();
    let today_str = crate::time::now_cn().format("%Y%m%d").to_string();
    for code in codes.iter().take(30) {
        let price = py_round(rng.gen_range(5.0..80.0), 2);
        let mut m = RowMap::new();
        m.insert("ts_code".into(), Value::from(code.as_str()));
        m.insert("curr_price".into(), json!(price));
        m.insert(
            "total_mv".into(),
            json!(py_round(rng.gen_range(1e9..1e12), 0)),
        );
        m.insert(
            "pe_ttm".into(),
            json!(py_round(rng.gen_range(5.0..50.0), 2)),
        );
        m.insert(
            "pe_dyn".into(),
            json!(py_round(rng.gen_range(5.0..50.0), 2)),
        );
        m.insert("pb".into(), json!(py_round(rng.gen_range(0.5..5.0), 2)));
        m.insert("roe".into(), json!(py_round(rng.gen_range(5.0..25.0), 2)));
        m.insert(
            "revenue_growth".into(),
            json!(py_round(rng.gen_range(-20.0..50.0), 2)),
        );
        m.insert(
            "net_profit_growth".into(),
            json!(py_round(rng.gen_range(-30.0..60.0), 2)),
        );
        m.insert(
            "gross_margin".into(),
            json!(py_round(rng.gen_range(10.0..60.0), 2)),
        );
        m.insert(
            "net_margin".into(),
            json!(py_round(rng.gen_range(5.0..30.0), 2)),
        );
        m.insert(
            "div_rate".into(),
            json!(py_round(rng.gen_range(0.0..5.0), 2)),
        );
        m.insert("update_date".into(), Value::from(today_str.as_str()));
        rows.push(m);
    }
    rows
}

/// 检测 nt_* 表中是否存在 mock 样品数据（对齐 `detect_mock_sample_data`）。
pub async fn detect_mock_sample_data(state: &AppState) -> Value {
    let mut marker_rows = 0i64;
    let mut matched: Vec<String> = Vec::new();
    for marker in MOCK_HOLDER_MARKERS {
        let like = format!("%{marker}%");
        let rows = match db::fetch_all(
            &state.db,
            "SELECT DISTINCT holder_name FROM nt_shareholders WHERE holder_name LIKE ? LIMIT 20",
            &[DbVal::text(&like)],
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(
                    "国家队ETL: 样品数据检测失败 err={}",
                    e.message().chars().take(200).collect::<String>()
                );
                return json!({
                    "detected": false, "matched_holders": [], "marker_rows": 0,
                    "error": e.message().chars().take(200).collect::<String>(),
                });
            }
        };
        for r in &rows {
            if let Some(name) = r.get("holder_name").and_then(Value::as_str) {
                let name = name.to_string();
                if !matched.contains(&name) {
                    matched.push(name);
                }
            }
        }
        let cnt = db::count(
            &state.db,
            "SELECT COUNT(*) FROM nt_shareholders WHERE holder_name LIKE ?",
            &[DbVal::text(&like)],
        )
        .await
        .unwrap_or(0);
        marker_rows += cnt;
    }
    json!({
        "detected": !matched.is_empty(),
        "matched_holders": matched,
        "marker_rows": marker_rows,
    })
}

/// 手术式清理样品数据（对齐 `purge_mock_sample_data`）：只删按持有人维度表中命中 marker 的行。
pub async fn purge_mock_sample_data(state: &AppState) -> AppResult<Value> {
    let info = detect_mock_sample_data(state).await;
    if !info
        .get("detected")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(json!({
            "purged": false, "reason": "no_mock_sample_detected", "detect": info,
        }));
    }
    let where_ = (0..MOCK_HOLDER_MARKERS.len())
        .map(|_| "holder_name LIKE ?")
        .collect::<Vec<_>>()
        .join(" OR ");
    let binds: Vec<DbVal> = MOCK_HOLDER_MARKERS
        .iter()
        .map(|m| DbVal::Text(format!("%{m}%")))
        .collect();
    let mut deleted = serde_json::Map::new();
    for tbl in [
        "nt_shareholders",
        "nt_positions_analysis",
        "nt_history_cost",
    ] {
        let res = db::execute(
            &state.db,
            &format!("DELETE FROM {tbl} WHERE {where_}"),
            &binds,
        )
        .await;
        match res {
            Ok(n) => {
                deleted.insert(tbl.to_string(), json!(n as i64));
            }
            Err(e) => {
                deleted.insert(tbl.to_string(), json!(-1));
                tracing::warn!(
                    "国家队ETL: 手术式清理样品数据失败 table={tbl} err={}",
                    e.message().chars().take(120).collect::<String>()
                );
            }
        }
    }
    for tbl in [
        "nt_market_data",
        "nt_stock_fundamentals",
        "nt_corporate_actions",
        "bank_rsi_daily",
    ] {
        deleted.insert(tbl.to_string(), json!(0));
    }
    let matched = info.get("matched_holders").cloned().unwrap_or(Value::Null);
    let deleted_val = Value::Object(deleted.clone());
    tracing::info!(
        "国家队ETL: MOCK=false 检测到样品标记，已手术式清理(不清空整表) matched={matched} deleted={deleted_val}"
    );
    Ok(json!({
        "purged": true, "detect": info, "deleted": deleted, "mode": "surgical",
    }))
}

/// MOCK_MODE=false 时先检测并清理样品数据（对齐 `cleanup_mock_if_needed`）。
pub async fn cleanup_mock_if_needed(state: &AppState) -> Option<Value> {
    if state.config.nationaltm_mock {
        return None;
    }
    match purge_mock_sample_data(state).await {
        Ok(r) => {
            if r.get("purged").and_then(Value::as_bool).unwrap_or(false) {
                Some(r)
            } else {
                None
            }
        }
        Err(e) => {
            tracing::warn!("国家队ETL: 样品数据清理失败 err={}", e.message());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_holders_and_stocks_match_source() {
        assert_eq!(
            MOCK_HOLDER_MARKERS,
            ["一一一组合", "一六零三组合", "一零零二组合"]
        );
        assert_eq!(MOCK_HOLDERS.len(), 8);
        assert_eq!(MOCK_HOLDERS[0].0, "中央汇金资产管理有限责任公司");
        assert_eq!(MOCK_STOCKS.len(), 15);
        assert_eq!(MOCK_STOCKS[0], ("600000", "浦发银行"));
        assert_eq!(MOCK_STOCKS[14], ("600900", "长江电力"));
    }

    #[test]
    fn mock_shareholders_shape() {
        let codes: Vec<String> = MOCK_STOCKS.iter().map(|(c, _)| c.to_string()).collect();
        let rows = mock_generate_shareholders(&codes, 4);
        // 前 12 只 × 1..4 机构 × 5 报告期 × 2 口径
        assert!(rows.len() >= 12 * 5 * 2);
        assert!(rows.len() <= 12 * 4 * 5 * 2);
        assert!(rows.len() % 10 == 0);
        for r in &rows {
            assert!(r["report_type"] == "TOP10" || r["report_type"] == "TOP10_FLOAT");
            let hold = r["hold_amount"].as_f64().unwrap();
            assert!((100.0..=5000.0).contains(&hold));
            assert!(r["ann_date"].as_str().unwrap().len() == 8);
        }
        let codes_present: std::collections::HashSet<&str> = rows
            .iter()
            .filter_map(|r| r.get("ts_code").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(codes_present.len(), 12);
    }

    #[test]
    fn mock_market_and_fundamentals_shape() {
        let codes: Vec<String> = MOCK_STOCKS.iter().map(|(c, _)| c.to_string()).collect();
        let rows = mock_generate_market_data(&codes);
        assert!(!rows.is_empty());
        assert!(rows.len() % 15 == 0);
        for r in &rows {
            let o = r["open"].as_f64().unwrap();
            let c = r["close"].as_f64().unwrap();
            let h = r["high"].as_f64().unwrap();
            let l = r["low"].as_f64().unwrap();
            assert!(h >= o.max(c) - 1e-9);
            assert!(l <= o.min(c) + 1e-9);
            assert!(r["volume"].as_f64().unwrap() >= 1e6);
            assert_eq!(r["trade_date"].as_str().unwrap().len(), 8);
        }
        let fund = mock_generate_fundamentals(&codes);
        assert_eq!(fund.len(), 15);
        assert_eq!(fund[0]["update_date"].as_str().unwrap().len(), 8);
        assert!(fund[0]["total_mv"].as_f64().unwrap() >= 1e9);
    }
}
