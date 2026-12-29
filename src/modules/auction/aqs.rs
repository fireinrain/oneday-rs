//! 集合竞价的纯逻辑（无 DB / 网络），对齐 `app/auction_logic.py`：
//! 行情时间戳窗口过滤、覆盖率门禁、有快照交易日回退、空值沉底排序、
//! AQS v2 评分（竞价信号 60 + 历史趋势 40 - 风险惩罚 ≤40）与历史验证统计。
use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use crate::db::RowMap;

pub fn value_f(v: Option<&Value>) -> Option<f64> {
    let v = v?;
    let f = match v {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => return None,
    };
    if f.is_finite() {
        Some(f)
    } else {
        None
    }
}

pub fn fv(row: &Map<String, Value>, key: &str) -> Option<f64> {
    value_f(row.get(key))
}

pub fn median(mut xs: Vec<f64>) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = xs.len();
    Some(if n % 2 == 1 {
        xs[n / 2]
    } else {
        (xs[n / 2 - 1] + xs[n / 2]) / 2.0
    })
}

fn round_to(x: f64, digits: i32) -> f64 {
    crate::modules::common::py_round(x, digits)
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

// ---------------------------------------------------------------- 采集窗口 / 覆盖率
/// 按行情时间戳挑出当日 9:25~9:29 的有效行；返回 (kept, stale_date, outside_window)。
pub fn filter_kept(
    raw: Vec<RowMap>,
    d: &str,
    quote_window: (&str, &str),
) -> (Vec<RowMap>, i64, i64) {
    let (lo, hi) = quote_window;
    let mut kept = Vec::new();
    let mut stale = 0i64;
    let mut outside = 0i64;
    for r in raw {
        let ts = r
            .get("ts")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let bytes = ts.as_bytes();
        if ts.len() < 12
            || !bytes[..8].iter().all(u8::is_ascii_digit)
            || !bytes[8..12].iter().all(u8::is_ascii_digit)
        {
            stale += 1;
            continue;
        }
        if &ts[..8] != d {
            stale += 1;
            continue;
        }
        if !(lo <= &ts[8..12] && &ts[8..12] <= hi) {
            outside += 1;
            continue;
        }
        let mut row = r;
        row.remove("ts");
        row.insert("date".into(), Value::from(d));
        row.insert("captured_at".into(), Value::from(ts.clone()));
        let open = row.get("open").cloned().unwrap_or(Value::Null);
        row.insert("price".into(), open); // 竞价成交价就是今开
        kept.push(row);
    }
    (kept, stale, outside)
}

/// 覆盖率；总数未知时返回 None。
pub fn coverage(kept: usize, total: usize) -> Option<f64> {
    if total > 0 {
        Some(round_to(kept as f64 / total as f64, 4))
    } else {
        None
    }
}

pub fn is_complete(cov: Option<f64>, min_coverage: f64) -> bool {
    matches!(cov, Some(c) if c >= min_coverage)
}

/// 取 d 之前**真实有快照**的最近 n 个交易日（新 → 旧）。
pub fn history_days(all_dates: &[String], d: &str, n: usize) -> Vec<String> {
    let ds: HashSet<&String> = all_dates
        .iter()
        .filter(|x| x.len() == 8 && x.chars().all(|c| c.is_ascii_digit()) && x.as_str() < d)
        .collect();
    let mut v: Vec<String> = ds.into_iter().cloned().collect();
    v.sort_by(|a, b| b.cmp(a));
    v.truncate(n);
    v
}

// ---------------------------------------------------------------- 排序
fn sort_cmp(a: &Map<String, Value>, b: &Map<String, Value>, key: &str) -> std::cmp::Ordering {
    match (a.get(key), b.get(key)) {
        (Some(Value::Number(x)), Some(Value::Number(y))) => {
            let (x, y) = (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0));
            x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
        }
        (av, bv) => {
            let text = |v: Option<&Value>| match v {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => "None".to_string(),
            };
            text(av).cmp(&text(bv))
        }
    }
}

/// 按 key 排序；None/NaN 恒定沉底。`aqs_score` 额外把不可排名/非候选沉底。
pub fn sort_items(
    items: Vec<Map<String, Value>>,
    key: &str,
    desc: bool,
) -> Vec<Map<String, Value>> {
    let mut good = Vec::new();
    let mut bad = Vec::new();
    for it in items {
        let v = it.get(key);
        let mut unusable = match v {
            None | Some(Value::Null) => true,
            Some(Value::Number(n)) => n.as_f64().map(|x| x.is_nan()).unwrap_or(false),
            _ => false,
        };
        if key == "aqs_score" {
            let is_false = |k: &str| matches!(it.get(k), Some(Value::Bool(false)));
            if is_false("aqs_rankable") || is_false("aqs_candidate") {
                unusable = true;
            }
        }
        if unusable {
            bad.push(it);
        } else {
            good.push(it);
        }
    }
    if desc {
        good.sort_by(|a, b| sort_cmp(b, a, key));
    } else {
        good.sort_by(|a, b| sort_cmp(a, b, key));
    }
    good.extend(bad);
    good
}

// ---------------------------------------------------------------- 按日汇总
pub fn daily_stat_of(date: &str, rows: &[RowMap]) -> RowMap {
    let mut gaps = Vec::new();
    let mut amounts = Vec::new();
    let mut vols = Vec::new();
    let mut n = 0i64;
    for r in rows {
        n += 1;
        if let Some(g) = fv(r, "gap_pct") {
            gaps.push(g);
        }
        if let Some(a) = fv(r, "amount") {
            amounts.push(a);
        }
        if let Some(v) = fv(r, "vol") {
            vols.push(v);
        }
    }
    Map::from_iter([
        ("date".to_string(), json!(date)),
        ("count".to_string(), json!(n)),
        (
            "avg_gap".to_string(),
            if gaps.is_empty() {
                Value::Null
            } else {
                json!(round_to(gaps.iter().sum::<f64>() / gaps.len() as f64, 3))
            },
        ),
        (
            "gap_up".to_string(),
            json!(gaps.iter().filter(|g| **g > 0.0).count()),
        ),
        (
            "gap_down".to_string(),
            json!(gaps.iter().filter(|g| **g < 0.0).count()),
        ),
        (
            "total_amount".to_string(),
            json!(round_to(amounts.iter().sum::<f64>(), 2)),
        ),
        (
            "total_vol".to_string(),
            json!(round_to(vols.iter().sum::<f64>(), 2)),
        ),
    ])
}

// ---------------------------------------------------------------- 分段打分
/// 分段阈值打分；缺失/非法/NaN → None（不能等同 0 分）。
pub fn band(v: Option<f64>, bands: &[(f64, f64)]) -> Option<f64> {
    let v = v.filter(|x| x.is_finite())?;
    for (upper, score) in bands {
        if v < *upper {
            return Some(*score);
        }
    }
    bands.last().map(|(_, s)| *s)
}

/// 风险惩罚分段：缺失/非法一律 0 分。
fn pen(v: Option<f64>, bands: &[(f64, f64)]) -> f64 {
    let Some(v) = v.filter(|x| x.is_finite()) else {
        return 0.0;
    };
    for (upper, p) in bands {
        if v < *upper {
            return *p;
        }
    }
    bands.last().map(|(_, p)| *p).unwrap_or(0.0)
}

const INF: f64 = f64::INFINITY;

pub fn board_of(code: &str) -> &'static str {
    if code.starts_with("688") || code.starts_with("689") {
        "star"
    } else if code.starts_with("300") || code.starts_with("301") {
        "gem"
    } else {
        "main"
    }
}

/// 同板/同组中位数；空或全 None 返回 None。
pub fn board_median(vals: &[Option<f64>]) -> Option<f64> {
    median(
        vals.iter()
            .filter_map(|v| v.filter(|x| x.is_finite()))
            .collect(),
    )
}

/// 板块涨跌停幅度（%）：主板 10，创业板/科创板 20。
pub fn limit_pct_of(code: &str) -> f64 {
    if matches!(board_of(code), "gem" | "star") {
        20.0
    } else {
        10.0
    }
}

pub fn is_st_name(name: Option<&Value>) -> bool {
    let n = match name {
        Some(Value::String(s)) => s.to_uppercase(),
        Some(v) => v.to_string().to_uppercase(),
        None => String::new(),
    };
    n.contains("ST")
}

/// 按昨收与板块幅度计算精确涨停价（分）。
pub fn limit_up_price_of(pre_close: Option<f64>, code: &str) -> Option<f64> {
    let p = pre_close.filter(|p| *p > 0.0)?;
    let raw = p * (1.0 + limit_pct_of(code) / 100.0);
    Some((raw * 100.0 + 0.5).floor() / 100.0)
}

/// 跌停价（分）。
pub fn limit_down_price_of(pre_close: Option<f64>, code: &str) -> Option<f64> {
    let p = pre_close.filter(|p| *p > 0.0)?;
    let raw = p * (1.0 - limit_pct_of(code) / 100.0);
    Some((raw * 100.0 + 0.5).floor() / 100.0)
}

/// 把量比按真实样本数向先验收缩：w = n/(n+strength)。
pub fn shrink_vol_vs5(
    value: Option<f64>,
    n: Option<f64>,
    prior: Option<f64>,
    strength: f64,
) -> Option<f64> {
    let v = value.filter(|x| x.is_finite())?;
    let pr = prior.filter(|p| x_finite(*p) && *p > 0.0).unwrap_or(1.0);
    let Some(n) = n else {
        return Some(round_to(v, 4));
    };
    let nn = n;
    if !nn.is_finite() || nn <= 0.0 {
        return Some(round_to(pr, 4));
    }
    let w = nn / (nn + strength);
    Some(round_to(w * v + (1.0 - w) * pr, 4))
}
fn x_finite(x: f64) -> bool {
    x.is_finite()
}

pub fn score_gap(gap_pct: Option<f64>, limit_pct: Option<f64>) -> Option<f64> {
    let mut v = gap_pct;
    if let Some(lp) = limit_pct.filter(|lp| *lp != 0.0) {
        let f = gap_pct.filter(|x| x.is_finite())?;
        if lp <= 0.0 {
            return None;
        }
        v = Some(f * 10.0 / lp);
    }
    band(
        v,
        &[
            (-2.0, 0.0),
            (0.0, 3.0),
            (0.5, 8.0),
            (1.5, 16.0),
            (2.5, 20.0),
            (4.0, 15.0),
            (6.0, 8.0),
            (INF, 3.0),
        ],
    )
}

pub fn score_vol_vs5(v: Option<f64>) -> Option<f64> {
    band(
        v,
        &[
            (0.5, 0.0),
            (1.0, 4.0),
            (1.5, 7.0),
            (2.0, 10.0),
            (3.0, 13.0),
            (5.0, 16.0),
            (10.0, 18.0),
            (INF, 20.0),
        ],
    )
}

pub fn score_amount_ffmv(pct: Option<f64>) -> Option<f64> {
    band(
        pct,
        &[
            (0.005, 0.0),
            (0.01, 3.0),
            (0.02, 6.0),
            (0.05, 10.0),
            (0.10, 14.0),
            (0.20, 17.0),
            (0.50, 20.0),
            (1.00, 17.0),
            (INF, 12.0),
        ],
    )
}

pub fn score_gap_chg(pp: Option<f64>) -> Option<f64> {
    let pp = pp.filter(|x| x.is_finite())?;
    if pp <= -2.0 {
        return Some(0.0);
    }
    band(
        Some(pp),
        &[(-0.5, 2.0), (0.5, 5.0), (1.5, 8.0), (3.0, 10.0), (INF, 7.0)],
    )
}

pub fn score_board_gap(board_gap_pct: Option<f64>) -> Option<f64> {
    band(
        board_gap_pct,
        &[(-1.0, 0.0), (0.0, 3.0), (0.5, 6.0), (1.5, 9.0), (INF, 10.0)],
    )
}

pub fn score_amount_liq(amount: Option<f64>, min_amount: f64) -> Option<f64> {
    let a = amount.filter(|x| x.is_finite())?;
    if a < min_amount {
        return Some(0.0);
    }
    band(Some(a), &[(5e6, 2.0), (1e7, 3.0), (3e7, 4.0), (INF, 5.0)])
}

pub fn score_trend_3_5(ret_3d: Option<f64>, ret_5d: Option<f64>) -> Option<f64> {
    let a = band(
        ret_3d,
        &[
            (-0.08, 0.0),
            (-0.02, 2.0),
            (0.02, 5.0),
            (0.06, 7.0),
            (0.12, 6.0),
            (0.25, 4.0),
            (INF, 2.0),
        ],
    )?;
    let b = band(
        ret_5d,
        &[
            (-0.12, 0.0),
            (-0.03, 2.0),
            (0.03, 5.0),
            (0.10, 7.0),
            (0.20, 6.0),
            (0.40, 4.0),
            (INF, 2.0),
        ],
    )?;
    Some(round_to((a + b) / 14.0 * 15.0, 2))
}

pub fn score_trend_10(ret_10d: Option<f64>) -> Option<f64> {
    let v = band(
        ret_10d,
        &[
            (-0.15, 0.0),
            (-0.05, 2.0),
            (0.03, 5.0),
            (0.10, 8.0),
            (0.20, 7.0),
            (0.40, 5.0),
            (INF, 3.0),
        ],
    )?;
    Some(round_to(v / 8.0 * 10.0, 2))
}

pub fn score_excess(excess_ret_5d: Option<f64>) -> Option<f64> {
    band(
        excess_ret_5d,
        &[
            (-0.10, 0.0),
            (-0.03, 2.0),
            (0.02, 6.0),
            (0.08, 10.0),
            (INF, 8.0),
        ],
    )
}

pub fn score_ma_pos(close_vs_ma5: Option<f64>, dist_20d_high: Option<f64>) -> Option<f64> {
    let a = band(
        close_vs_ma5,
        &[(-0.05, 0.0), (0.0, 1.5), (0.03, 2.5), (INF, 2.0)],
    )?;
    let b = band(
        dist_20d_high,
        &[
            (-0.20, 0.0),
            (-0.10, 1.0),
            (-0.03, 2.5),
            (0.0, 2.0),
            (INF, 1.0),
        ],
    )?;
    Some(round_to(a + b, 2))
}

pub fn risk_overheat(ret_5d: Option<f64>, ret_10d: Option<f64>, ret_20d: Option<f64>) -> f64 {
    let p5 = pen(
        ret_5d,
        &[
            (0.05, 0.0),
            (0.10, 2.0),
            (0.15, 5.0),
            (0.20, 9.0),
            (0.30, 12.0),
            (INF, 15.0),
        ],
    );
    let p10 = pen(
        ret_10d,
        &[
            (0.08, 0.0),
            (0.15, 2.0),
            (0.25, 5.0),
            (0.35, 8.0),
            (0.50, 11.0),
            (INF, 14.0),
        ],
    );
    let p20 = pen(
        ret_20d,
        &[
            (0.20, 0.0),
            (0.30, 1.0),
            (0.45, 3.0),
            (0.65, 5.0),
            (0.90, 7.0),
            (INF, 8.0),
        ],
    );
    (p5 + p10 + p20).min(15.0)
}

pub fn risk_limit_up(streak: Option<f64>) -> f64 {
    pen(
        streak,
        &[
            (1.0, 0.0),
            (2.0, 3.0),
            (3.0, 6.0),
            (4.0, 8.0),
            (5.0, 10.0),
            (INF, 10.0),
        ],
    )
}

pub fn risk_volatility(volatility_10d: Option<f64>, volatility_20d: Option<f64>) -> f64 {
    let bands = [
        (0.03, 0.0),
        (0.05, 3.0),
        (0.07, 6.0),
        (0.09, 8.0),
        (INF, 10.0),
    ];
    let a = pen(volatility_10d, &bands);
    match volatility_20d {
        None => a,
        Some(_) => a.max(pen(volatility_20d, &bands)),
    }
}

pub fn risk_weakness(ret_5d: Option<f64>) -> f64 {
    let Some(v) = ret_5d.filter(|x| x.is_finite()) else {
        return 0.0;
    };
    if v <= -0.15 {
        5.0
    } else if v <= -0.10 {
        3.0
    } else if v <= -0.05 {
        1.0
    } else {
        0.0
    }
}

pub const NEUTRAL_FILL: f64 = 0.5;
pub const DIM_KEYS_SIGNAL: [&str; 6] = [
    "gap",
    "vol_vs5",
    "amount_ffmv",
    "amount_liq",
    "gap_chg",
    "industry",
];
pub const DIM_KEYS_HISTORY: [&str; 4] = ["trend_3_5", "trend_10", "excess_5d", "ma_pos"];

fn signal_weight(k: &str) -> f64 {
    match k {
        "gap" => 15.0,
        "vol_vs5" => 10.0,
        "amount_ffmv" => 15.0,
        "amount_liq" => 5.0,
        "gap_chg" => 5.0,
        "industry" => 10.0,
        _ => 0.0,
    }
}
fn history_weight(k: &str) -> f64 {
    match k {
        "trend_3_5" => 15.0,
        "trend_10" => 10.0,
        "excess_5d" => 10.0,
        "ma_pos" => 5.0,
        _ => 0.0,
    }
}

fn frac(score: Option<f64>, max_score: f64) -> Option<f64> {
    let s = score?;
    if max_score <= 0.0 {
        return None;
    }
    Some((s / max_score).clamp(0.0, 1.0))
}

fn used_vol_vs5(item: &Map<String, Value>) -> Option<f64> {
    if let Some(v) = value_f(item.get("vol_vs5_shrunk")) {
        return Some(v);
    }
    shrink_vol_vs5(
        fv(item, "vol_vs5"),
        fv(item, "vol_vs5_n"),
        fv(item, "vol_vs5_prior"),
        2.0,
    )
}

fn dim_fractions(
    item: &Map<String, Value>,
) -> (HashMap<String, Option<f64>>, HashMap<String, Option<f64>>) {
    let code = item.get("code").and_then(Value::as_str).unwrap_or("");
    let lp = fv(item, "limit_pct")
        .filter(|x| *x != 0.0)
        .unwrap_or_else(|| limit_pct_of(code));
    let gap_raw = fv(item, "gap_pct");
    let strength_gap = fv(item, "industry_gap_pct").or_else(|| fv(item, "board_gap_pct"));
    let mut sig = HashMap::new();
    sig.insert("gap".to_string(), frac(score_gap(gap_raw, Some(lp)), 20.0));
    sig.insert(
        "vol_vs5".to_string(),
        frac(score_vol_vs5(used_vol_vs5(item)), 20.0),
    );
    sig.insert(
        "amount_ffmv".to_string(),
        frac(score_amount_ffmv(fv(item, "amount_ffmv_pct")), 20.0),
    );
    sig.insert(
        "amount_liq".to_string(),
        frac(score_amount_liq(fv(item, "amount"), 2e6), 5.0),
    );
    sig.insert(
        "gap_chg".to_string(),
        frac(score_gap_chg(fv(item, "gap_chg_pp")), 10.0),
    );
    sig.insert(
        "industry".to_string(),
        frac(score_board_gap(strength_gap), 10.0),
    );
    let mut hist = HashMap::new();
    hist.insert(
        "trend_3_5".to_string(),
        frac(
            score_trend_3_5(fv(item, "ret_3d"), fv(item, "ret_5d")),
            15.0,
        ),
    );
    hist.insert(
        "trend_10".to_string(),
        frac(score_trend_10(fv(item, "ret_10d")), 10.0),
    );
    hist.insert(
        "excess_5d".to_string(),
        frac(score_excess(fv(item, "excess_ret_5d")), 10.0),
    );
    hist.insert(
        "ma_pos".to_string(),
        frac(
            score_ma_pos(fv(item, "close_vs_ma5"), fv(item, "dist_20d_high")),
            5.0,
        ),
    );
    (sig, hist)
}

/// 「一致过热」标记：历史已明显上涨/连板，同时今天仍大幅高开。
pub fn consensus_overheat(item: &Map<String, Value>, overheat_pen: f64) -> (bool, Vec<String>) {
    let code = item.get("code").and_then(Value::as_str).unwrap_or("");
    let lp = fv(item, "limit_pct")
        .filter(|x| *x != 0.0)
        .unwrap_or_else(|| limit_pct_of(code));
    let gap = fv(item, "gap_pct");
    let gap_norm = gap.map(|g| round_to(g * 10.0 / lp, 2));
    let r5 = fv(item, "ret_5d");
    let r20 = fv(item, "ret_20d");
    let streak = item.get("limit_up_streak").and_then(|v| match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    });
    let mut reasons: Vec<String> = Vec::new();
    if r5.map(|x| x >= 0.15).unwrap_or(false) {
        reasons.push("5日涨幅≥15%".into());
    }
    if r20.map(|x| x >= 0.35).unwrap_or(false) {
        reasons.push("20日涨幅≥35%".into());
    }
    if streak.map(|x| x >= 3).unwrap_or(false) {
        reasons.push("连板≥3".into());
    }
    if overheat_pen >= 9.0 {
        reasons.push("过热扣分≥9".into());
    }
    let mut flag = !reasons.is_empty() && gap_norm.map(|g| g >= 2.0).unwrap_or(false);
    if !flag
        && r5.map(|x| x >= 0.25).unwrap_or(false)
        && gap_norm.map(|g| g >= 1.0).unwrap_or(false)
    {
        flag = true;
        reasons.push("5日涨幅≥25%且高开≥1%".into());
    }
    if !flag && overheat_pen >= 9.0 && gap_norm.map(|g| g >= 1.5).unwrap_or(false) {
        flag = true;
        reasons.push("过热且高开≥1.5%".into());
    }
    (flag, reasons)
}

/// AQS v2（修订版）：固定 100 分制，缺失正向维度按中性先验填充。
pub fn aqs_v2(
    item: &Map<String, Value>,
    priors: &HashMap<String, f64>,
    neutral_fill: f64,
) -> RowMap {
    let code = item.get("code").and_then(Value::as_str).unwrap_or("");
    let lp = fv(item, "limit_pct")
        .filter(|x| *x != 0.0)
        .unwrap_or_else(|| limit_pct_of(code));
    let (sig_frac, hist_frac) = dim_fractions(item);

    let mut signal_obs = 0.0;
    let mut signal_fill = 0.0;
    let mut s_obs_max = 0.0;
    let mut missing: Vec<String> = Vec::new();
    for key in DIM_KEYS_SIGNAL {
        let weight = signal_weight(key);
        match sig_frac.get(key).copied().flatten() {
            None => {
                signal_fill += weight * priors.get(key).copied().unwrap_or(neutral_fill);
                missing.push(key.to_string());
            }
            Some(f) => {
                signal_obs += f * weight;
                s_obs_max += weight;
            }
        }
    }
    let mut history_obs = 0.0;
    let mut history_fill = 0.0;
    let mut h_obs_max = 0.0;
    for key in DIM_KEYS_HISTORY {
        let weight = history_weight(key);
        match hist_frac.get(key).copied().flatten() {
            None => {
                history_fill += weight * priors.get(key).copied().unwrap_or(neutral_fill);
                missing.push(key.to_string());
            }
            Some(f) => {
                history_obs += f * weight;
                h_obs_max += weight;
            }
        }
    }

    // 第三层：风险惩罚（组内封顶，组间相加，最多 40）
    let r5 = fv(item, "ret_5d");
    let r10 = fv(item, "ret_10d");
    let r20 = fv(item, "ret_20d");
    let vol10 = fv(item, "volatility_10d");
    let vol20 = fv(item, "volatility_20d");
    let streak = fv(item, "limit_up_streak");
    let oh = risk_overheat(r5, r10, r20);
    let lu = risk_limit_up(streak);
    let vo = risk_volatility(vol10, vol20);
    let wk = risk_weakness(r5);
    let risk = round_to((oh + lu + vo + wk).min(40.0), 2);

    let mut risk_cov_weight = 0.0;
    if [r5, r10, r20].iter().any(|v| v.is_some()) {
        risk_cov_weight += 15.0;
    }
    if streak.is_some() {
        risk_cov_weight += 10.0;
    }
    if [vol10, vol20].iter().any(|v| v.is_some()) {
        risk_cov_weight += 10.0;
    }
    if r5.is_some() {
        risk_cov_weight += 5.0;
    }
    let risk_coverage = round_to(risk_cov_weight / 40.0, 4);

    let sig_scored = signal_obs + signal_fill;
    let hist_scored = history_obs + history_fill;
    let raw = round_to((sig_scored + hist_scored - risk).max(0.0), 2);
    let score = raw;

    let observed_weight = s_obs_max + h_obs_max;
    let coverage = round_to(observed_weight / 100.0, 4);
    let rankable = observed_weight >= 80.0 && risk_coverage >= 0.75;

    let amount = fv(item, "amount");
    let liq_ok = amount.map(|a| a >= 2e6).unwrap_or(false);
    let pre_close = fv(item, "pre_close");
    let price = fv(item, "price").or_else(|| fv(item, "open"));
    let limit_price = limit_up_price_of(pre_close, code);
    let open_limit_up = match (limit_price, price) {
        (Some(lp), Some(p)) => p >= lp - 0.001,
        _ => false,
    };
    let st = is_st_name(item.get("name"));
    let tradable = liq_ok && price.map(|p| p > 0.0).unwrap_or(false) && !st && !open_limit_up;
    let (overheat, overheat_reasons) = consensus_overheat(item, oh);
    let candidate = rankable && tradable && !overheat;

    let mut blockers: Vec<String> = Vec::new();
    if observed_weight < 80.0 {
        blockers.push(format!("正向覆盖不足({:.0}/100)", observed_weight));
    }
    if risk_coverage < 0.75 {
        blockers.push(format!("风险维度缺失({:.0}%)", risk_coverage * 100.0));
    }
    if !liq_ok {
        blockers.push("竞价额<200万".into());
    }
    if st {
        blockers.push("ST".into());
    }
    if open_limit_up {
        blockers.push("竞价涨停开".into());
    }
    if overheat {
        blockers.push("一致过热".into());
    }
    if !tradable {
        blockers.push("不可成交条件".into());
    }

    let vol_shrunk = used_vol_vs5(item);
    let opt = |v: Option<f64>| v.map(Value::from).unwrap_or(Value::Null);
    Map::from_iter([
        ("aqs_score".to_string(), json!(score)),
        ("aqs_score_raw".to_string(), json!(raw)),
        ("aqs_signal".to_string(), json!(round_to(signal_obs, 2))),
        ("aqs_signal_max".to_string(), json!(s_obs_max)),
        (
            "aqs_signal_filled".to_string(),
            json!(round_to(signal_fill, 2)),
        ),
        (
            "aqs_signal_scored".to_string(),
            json!(round_to(sig_scored, 2)),
        ),
        ("aqs_history".to_string(), json!(round_to(history_obs, 2))),
        ("aqs_history_max".to_string(), json!(h_obs_max)),
        (
            "aqs_history_filled".to_string(),
            json!(round_to(history_fill, 2)),
        ),
        (
            "aqs_history_scored".to_string(),
            json!(round_to(hist_scored, 2)),
        ),
        ("aqs_risk".to_string(), json!(risk)),
        ("aqs_risk_overheat".to_string(), json!(round_to(oh, 2))),
        ("aqs_risk_limitup".to_string(), json!(round_to(lu, 2))),
        ("aqs_risk_volatility".to_string(), json!(round_to(vo, 2))),
        ("aqs_risk_weakness".to_string(), json!(round_to(wk, 2))),
        ("aqs_max".to_string(), json!(observed_weight)),
        ("aqs_coverage".to_string(), json!(coverage)),
        (
            "aqs_filled_weight".to_string(),
            json!(round_to(100.0 - observed_weight, 2)),
        ),
        (
            "aqs_neutral_fill".to_string(),
            json!(round_to(signal_fill + history_fill, 2)),
        ),
        ("aqs_missing_dims".to_string(), json!(missing)),
        ("aqs_risk_coverage".to_string(), json!(risk_coverage)),
        ("aqs_rankable".to_string(), json!(rankable)),
        ("aqs_liquidity_ok".to_string(), json!(liq_ok)),
        ("aqs_limit_pct".to_string(), json!(lp)),
        ("aqs_limit_price".to_string(), opt(limit_price)),
        ("aqs_open_limit_up".to_string(), json!(open_limit_up)),
        ("aqs_st".to_string(), json!(st)),
        ("aqs_tradable".to_string(), json!(tradable)),
        ("aqs_overheat_consensus".to_string(), json!(overheat)),
        ("aqs_overheat_reasons".to_string(), json!(overheat_reasons)),
        ("aqs_candidate".to_string(), json!(candidate)),
        ("aqs_candidate_blockers".to_string(), json!(blockers)),
        (
            "vol_vs5_n".to_string(),
            item.get("vol_vs5_n").cloned().unwrap_or(Value::Null),
        ),
        ("vol_vs5_shrunk".to_string(), opt(vol_shrunk)),
        (
            "vol_vs5_low_conf".to_string(),
            json!(fv(item, "vol_vs5_n").map(|n| n < 3.0).unwrap_or(false)),
        ),
        (
            "gap_norm_pct".to_string(),
            opt(fv(item, "gap_pct").map(|g| round_to(g * 10.0 / lp, 4))),
        ),
    ])
}

/// 对当日横截面批量计算 AQS v2：先验中位数 + 同分位/十档/排名。
pub fn aqs_v2_batch(items: &mut [Map<String, Value>], neutral_fill: f64) {
    if items.is_empty() {
        return;
    }
    // 1) 同板块量比先验
    let mut board_vals: HashMap<&'static str, Vec<f64>> = HashMap::new();
    for it in items.iter() {
        let code = it.get("code").and_then(Value::as_str).unwrap_or("");
        if let (Some(v), Some(n)) = (fv(it, "vol_vs5"), fv(it, "vol_vs5_n")) {
            if n >= 3.0 {
                board_vals.entry(board_of(code)).or_default().push(v);
            }
        }
    }
    let board_prior: HashMap<&str, f64> = board_vals
        .iter()
        .filter_map(|(k, vs)| median(vs.clone()).map(|m| (*k, m)))
        .collect();
    let all_vals: Vec<f64> = board_vals.values().flatten().copied().collect();
    let global_prior = median(all_vals).unwrap_or(1.0);
    for it in items.iter_mut() {
        let missing = it.get("vol_vs5_prior").map(Value::is_null).unwrap_or(true);
        if missing {
            let code = it.get("code").and_then(Value::as_str).unwrap_or("");
            let prior = board_prior
                .get(board_of(code))
                .copied()
                .unwrap_or(global_prior);
            it.insert("vol_vs5_prior".into(), json!(round_to(prior, 4)));
        }
        let shrunk = used_vol_vs5(it);
        it.insert(
            "vol_vs5_shrunk".into(),
            shrunk.map(Value::from).unwrap_or(Value::Null),
        );
    }

    // 2) 横截面维度得分率中位数（先验）
    let mut samples: HashMap<String, Vec<f64>> = HashMap::new();
    for it in items.iter() {
        let (sig, hist) = dim_fractions(it);
        for k in DIM_KEYS_SIGNAL {
            if let Some(Some(f)) = sig.get(k) {
                samples.entry(k.to_string()).or_default().push(*f);
            }
        }
        for k in DIM_KEYS_HISTORY {
            if let Some(Some(f)) = hist.get(k) {
                samples.entry(k.to_string()).or_default().push(*f);
            }
        }
    }
    let mut priors: HashMap<String, f64> = HashMap::new();
    for (k, xs) in samples {
        let v = if xs.len() >= 3 {
            median(xs).unwrap_or(neutral_fill)
        } else {
            neutral_fill
        };
        priors.insert(k, round_to(v, 4));
    }

    // 3) 逐票评分
    for it in items.iter_mut() {
        let res = aqs_v2(it, &priors, neutral_fill);
        for (k, v) in res {
            it.insert(k, v);
        }
    }

    // 4) 可排名样本内的同分位 / 十分位 / 排名
    let ranked: Vec<f64> = items
        .iter()
        .filter(|it| {
            truthy(it.get("aqs_rankable")) && matches!(it.get("aqs_score"), Some(Value::Number(_)))
        })
        .filter_map(|it| fv(it, "aqs_score"))
        .collect();
    let n = ranked.len();
    let mut vals = ranked;
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    for it in items.iter_mut() {
        let usable =
            truthy(it.get("aqs_rankable")) && matches!(it.get("aqs_score"), Some(Value::Number(_)));
        if !usable || n == 0 {
            it.insert("aqs_pct".into(), Value::Null);
            it.insert("aqs_decile".into(), Value::Null);
            it.insert("aqs_rank".into(), Value::Null);
            continue;
        }
        let v = fv(it, "aqs_score").unwrap_or(0.0);
        let less = vals.iter().filter(|x| **x < v).count();
        let eq = vals.iter().filter(|x| **x == v).count();
        let pct = (less as f64 + 0.5 * eq as f64) / n as f64 * 100.0;
        it.insert("aqs_pct".into(), json!(round_to(pct, 2)));
        let decile = ((pct / 10.0).floor() as i64 + 1).clamp(1, 10);
        it.insert("aqs_decile".into(), json!(decile));
        it.insert(
            "aqs_rank".into(),
            json!(1 + vals.iter().filter(|x| **x > v).count()),
        );
    }
}

// ---------------------------------------------------------------- 历史特征
/// 从严格早于当日的日 K 计算历史特征（收益率口径 R_n = C(T-1)/C(T-n-1)-1）。
pub fn price_features(code: &str, rows: &[RowMap], before: Option<&str>) -> RowMap {
    let mut out = Map::new();
    for k in [
        "ret_1d",
        "ret_3d",
        "ret_5d",
        "ret_10d",
        "ret_20d",
        "close_vs_ma5",
        "dist_20d_high",
        "limit_up_streak",
        "volatility_10d",
        "volatility_20d",
    ] {
        out.insert(k.to_string(), Value::Null);
    }
    out.insert("kline_n".into(), json!(0));

    let mut data: Vec<&RowMap> = rows
        .iter()
        .filter(|r| {
            let d = r.get("date").and_then(Value::as_str).unwrap_or("");
            !d.is_empty() && before.map(|b| d < b).unwrap_or(true)
        })
        .collect();
    data.sort_by(|a, b| {
        a.get("date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("date").and_then(Value::as_str).unwrap_or(""))
    });
    let mut closes: Vec<f64> = Vec::new();
    let mut highs: Vec<f64> = Vec::new();
    let mut raw_limits: Vec<Option<bool>> = Vec::new();
    for r in data {
        let Some(c) = fv(r, "close").filter(|c| *c > 0.0) else {
            continue;
        };
        closes.push(c);
        let h = fv(r, "high").filter(|h| *h > 0.0).unwrap_or(c);
        highs.push(h);
        let mut flag: Option<bool> = None;
        if let (Some(rc), Some(refc)) = (fv(r, "raw_close"), fv(r, "ref_close")) {
            if rc > 0.0 && refc > 0.0 {
                if let Some(lp) = limit_up_price_of(Some(refc), code) {
                    flag = Some(rc >= lp - 0.001);
                }
            }
        }
        raw_limits.push(flag);
    }
    out.insert("kline_n".into(), json!(closes.len()));
    if closes.len() < 2 {
        return out;
    }
    let last = closes[closes.len() - 1];
    let ret = |n: usize, closes: &[f64]| -> Option<f64> {
        if closes.len() <= n {
            return None;
        }
        let base = closes[closes.len() - 1 - n];
        if base > 0.0 {
            Some(round_to(last / base - 1.0, 4))
        } else {
            None
        }
    };
    let set = |out: &mut Map<String, Value>, k: &str, v: Option<f64>| {
        out.insert(k.to_string(), v.map(Value::from).unwrap_or(Value::Null));
    };
    set(&mut out, "ret_1d", ret(1, &closes));
    set(&mut out, "ret_3d", ret(3, &closes));
    set(&mut out, "ret_5d", ret(5, &closes));
    set(&mut out, "ret_10d", ret(10, &closes));
    set(&mut out, "ret_20d", ret(20, &closes));
    if closes.len() >= 5 {
        let ma5 = closes[closes.len() - 5..].iter().sum::<f64>() / 5.0;
        set(
            &mut out,
            "close_vs_ma5",
            Some(round_to(last / ma5 - 1.0, 4)),
        );
    }
    if !highs.is_empty() {
        let h20 = highs[highs.len().saturating_sub(20)..]
            .iter()
            .copied()
            .fold(f64::MIN, f64::max);
        if h20 > 0.0 {
            set(
                &mut out,
                "dist_20d_high",
                Some(round_to(last / h20 - 1.0, 4)),
            );
        }
    }

    let threshold = if matches!(board_of(code), "gem" | "star") {
        0.198
    } else {
        0.098
    };
    let mut streak = 0i64;
    for i in (1..closes.len()).rev() {
        let hit = match raw_limits.get(i).copied().flatten() {
            Some(f) => f,
            None => closes[i] / closes[i - 1] - 1.0 >= threshold,
        };
        if hit {
            streak += 1;
        } else {
            break;
        }
    }
    out.insert("limit_up_streak".into(), json!(streak));

    let win = &closes[closes.len().saturating_sub(11)..];
    if win.len() >= 2 {
        let swings: Vec<f64> = (1..win.len())
            .map(|i| (win[i] / win[i - 1] - 1.0).abs())
            .collect();
        out.insert(
            "volatility_10d".into(),
            json!(round_to(
                swings.iter().sum::<f64>() / swings.len() as f64,
                4
            )),
        );
    }
    let win20 = &closes[closes.len().saturating_sub(21)..];
    if win20.len() >= 2 {
        let swings: Vec<f64> = (1..win20.len())
            .map(|i| (win20[i] / win20[i - 1] - 1.0).abs())
            .collect();
        out.insert(
            "volatility_20d".into(),
            json!(round_to(
                swings.iter().sum::<f64>() / swings.len() as f64,
                4
            )),
        );
    }
    out
}

// ---------------------------------------------------------------- 验证统计
fn limit_locked(code: &str, bar: &RowMap, pre_close: Option<f64>, up: bool) -> bool {
    let o = fv(bar, "open");
    let h = fv(bar, "high");
    let l = fv(bar, "low");
    let c = fv(bar, "close");
    let (Some(o), Some(h), Some(l), Some(c)) = (o, h, l, c) else {
        return false;
    };
    let vals = [o, h, l, c];
    let mx = vals.iter().copied().fold(f64::MIN, f64::max);
    let mn = vals.iter().copied().fold(f64::MAX, f64::min);
    if mx - mn > 1e-6 {
        return false;
    }
    let lp = if up {
        limit_up_price_of(pre_close, code)
    } else {
        limit_down_price_of(pre_close, code)
    };
    match lp {
        Some(lp) => (c - lp).abs() <= 0.02,
        None => false,
    }
}

pub fn limit_up_locked(code: &str, bar: &RowMap, pre_close: Option<f64>) -> bool {
    limit_locked(code, bar, pre_close, true)
}

pub fn limit_down_locked(code: &str, bar: &RowMap, pre_close: Option<f64>) -> bool {
    limit_locked(code, bar, pre_close, false)
}

/// 持仓期间最大有利/不利波动（%）。
pub fn mfe_mae_pct(entry: Option<f64>, bars: &[RowMap]) -> (Option<f64>, Option<f64>) {
    let Some(e) = entry.filter(|e| *e > 0.0) else {
        return (None, None);
    };
    let mut highs: Vec<f64> = Vec::new();
    let mut lows: Vec<f64> = Vec::new();
    for b in bars {
        if let Some(h) = fv(b, "high").filter(|h| *h > 0.0) {
            highs.push(h);
        }
        if let Some(l) = fv(b, "low").filter(|l| *l > 0.0) {
            lows.push(l);
        }
    }
    if highs.is_empty() || lows.is_empty() {
        return (None, None);
    }
    let hi = highs.iter().copied().fold(f64::MIN, f64::max);
    let lo = lows.iter().copied().fold(f64::MAX, f64::min);
    (
        Some(round_to((hi / e - 1.0) * 100.0, 3)),
        Some(round_to((lo / e - 1.0) * 100.0, 3)),
    )
}

fn avg_ranks(xs: &[f64]) -> Vec<f64> {
    let mut order: Vec<usize> = (0..xs.len()).collect();
    order.sort_by(|a, b| {
        xs[*a]
            .partial_cmp(&xs[*b])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut ranks = vec![0.0; xs.len()];
    let mut i = 0;
    while i < order.len() {
        let mut j = i;
        while j + 1 < order.len() && xs[order[j + 1]] == xs[order[i]] {
            j += 1;
        }
        let avg = (i + j) as f64 / 2.0 + 1.0;
        for k in i..=j {
            ranks[order[k]] = avg;
        }
        i = j + 1;
    }
    ranks
}

/// 秩相关（Spearman）；样本 < 3 或任一侧全同值返回 None。
pub fn spearman_ic(xs: &[f64], ys: &[f64]) -> Option<f64> {
    if xs.len() != ys.len() || xs.len() < 3 {
        return None;
    }
    let rx = avg_ranks(xs);
    let ry = avg_ranks(ys);
    let mx = rx.iter().sum::<f64>() / rx.len() as f64;
    let my = ry.iter().sum::<f64>() / ry.len() as f64;
    let vx: f64 = rx.iter().map(|x| (x - mx).powi(2)).sum();
    let vy: f64 = ry.iter().map(|y| (y - my).powi(2)).sum();
    if vx <= 0.0 || vy <= 0.0 {
        return None;
    }
    let cov: f64 = rx.iter().zip(&ry).map(|(x, y)| (x - mx) * (y - my)).sum();
    Some(round_to(cov / (vx * vy).sqrt(), 4))
}

fn group_stats(xs: &[&RowMap]) -> RowMap {
    let n = xs.len();
    let empty = || {
        Map::from_iter([
            ("n".to_string(), json!(0)),
            ("avg_ret".to_string(), Value::Null),
            ("median_ret".to_string(), Value::Null),
            ("win_rate".to_string(), Value::Null),
            ("avg_mfe".to_string(), Value::Null),
            ("avg_mae".to_string(), Value::Null),
        ])
    };
    if n == 0 {
        return empty();
    }
    let mut rets: Vec<f64> = xs.iter().filter_map(|r| fv(r, "ret")).collect();
    rets.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mfes: Vec<f64> = xs.iter().filter_map(|r| fv(r, "mfe")).collect();
    let maes: Vec<f64> = xs.iter().filter_map(|r| fv(r, "mae")).collect();
    if rets.is_empty() {
        let mut m = empty();
        m.insert("n".into(), json!(n));
        return m;
    }
    let mut m = Map::new();
    m.insert("n".into(), json!(rets.len()));
    m.insert(
        "avg_ret".into(),
        json!(round_to(rets.iter().sum::<f64>() / rets.len() as f64, 3)),
    );
    m.insert(
        "median_ret".into(),
        json!(round_to(median(rets.clone()).unwrap_or(0.0), 3)),
    );
    m.insert(
        "win_rate".into(),
        json!(round_to(
            rets.iter().filter(|x| **x > 0.0).count() as f64 / rets.len() as f64 * 100.0,
            1
        )),
    );
    m.insert(
        "avg_mfe".into(),
        if mfes.is_empty() {
            Value::Null
        } else {
            json!(round_to(mfes.iter().sum::<f64>() / mfes.len() as f64, 3))
        },
    );
    m.insert(
        "avg_mae".into(),
        if maes.is_empty() {
            Value::Null
        } else {
            json!(round_to(maes.iter().sum::<f64>() / maes.len() as f64, 3))
        },
    );
    m
}

/// 按日 IC / 分位组合 / 候选表现汇总；每行含 date,score,decile,candidate,ret,mfe,mae。
pub fn validation_summary(rows: &[RowMap]) -> RowMap {
    let small_days = 20;
    let small_samples = 200;
    let valid: Vec<&RowMap> = rows
        .iter()
        .filter(|r| fv(r, "score").is_some() && fv(r, "ret").is_some())
        .collect();
    let mut by_day: HashMap<String, Vec<&RowMap>> = HashMap::new();
    for r in &valid {
        let d = r
            .get("date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        by_day.entry(d).or_default().push(r);
    }
    let mut day_keys: Vec<String> = by_day.keys().cloned().collect();
    day_keys.sort();
    let mut daily_ic: Vec<Value> = Vec::new();
    for d in &day_keys {
        let xs = &by_day[d];
        if xs.len() < 3 {
            continue;
        }
        let scores: Vec<f64> = xs.iter().filter_map(|r| fv(r, "score")).collect();
        let rets: Vec<f64> = xs.iter().filter_map(|r| fv(r, "ret")).collect();
        if let Some(ic) = spearman_ic(&scores, &rets) {
            daily_ic.push(json!({"date": d, "n": xs.len(), "ic": ic}));
        }
    }
    let ics: Vec<f64> = daily_ic.iter().filter_map(|x| x["ic"].as_f64()).collect();
    let mut groups = Map::new();
    for dec in 1..=10 {
        let g: Vec<&RowMap> = valid
            .iter()
            .copied()
            .filter(|r| {
                r.get("decile")
                    .and_then(|v| v.as_i64())
                    .or_else(|| r.get("decile").and_then(Value::as_f64).map(|f| f as i64))
                    == Some(dec)
            })
            .collect();
        let stats = group_stats(&g);
        if stats.get("n").and_then(Value::as_i64).unwrap_or(0) != 0 {
            groups.insert(dec.to_string(), Value::Object(stats));
        }
    }
    let cands: Vec<&RowMap> = valid
        .iter()
        .copied()
        .filter(|r| truthy(r.get("candidate")))
        .collect();
    let all_g = group_stats(&valid);
    let cand_g = group_stats(&cands);
    let days = by_day.len();
    let small = days < small_days || valid.len() < small_samples;
    let mut notes: Vec<String> = Vec::new();
    if small {
        notes.push(format!(
            "样本偏少（{days} 个交易日 / {} 条），只适合方向性检查，不能据此调参",
            valid.len()
        ));
    }
    notes.push("权重为文档中的第一版研究假设，未用本验证结果拟合，避免过拟合".into());
    notes.push("竞价价已是 9:25 撮合结果：验证不以竞价成交价回填买入，按 T 日收盘价入场（T 日一字涨停视为买不进），T+1 收盘卖出并扣除交易成本".into());
    let mut out = Map::new();
    out.insert("days".into(), json!(days));
    out.insert("samples".into(), json!(valid.len()));
    out.insert(
        "from".into(),
        day_keys
            .first()
            .cloned()
            .map(Value::from)
            .unwrap_or(Value::Null),
    );
    out.insert(
        "to".into(),
        day_keys
            .last()
            .cloned()
            .map(Value::from)
            .unwrap_or(Value::Null),
    );
    out.insert("daily_ic".into(), Value::Array(daily_ic));
    out.insert(
        "ic_mean".into(),
        if ics.is_empty() {
            Value::Null
        } else {
            json!(round_to(ics.iter().sum::<f64>() / ics.len() as f64, 4))
        },
    );
    out.insert(
        "ic_positive_rate".into(),
        if ics.is_empty() {
            Value::Null
        } else {
            json!(round_to(
                ics.iter().filter(|x| **x > 0.0).count() as f64 / ics.len() as f64 * 100.0,
                1
            ))
        },
    );
    out.insert("groups".into(), Value::Object(groups));
    out.insert("all".into(), Value::Object(all_g));
    out.insert("candidates".into(), Value::Object(cand_g));
    out.insert("small_sample".into(), json!(small));
    out.insert("notes".into(), json!(notes));
    out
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
    fn window_filter_classifies_rows() {
        let raw = vec![
            row(&[("ts", json!("20261224092530")), ("open", json!(10.0))]),
            row(&[("ts", json!("20261223092530"))]),
            row(&[("ts", json!("20261224093001"))]),
            row(&[("ts", json!("bad"))]),
        ];
        let (kept, stale, outside) = filter_kept(raw, "20261224", ("0925", "0929"));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["captured_at"], "20261224092530");
        assert_eq!(kept[0]["price"], 10.0);
        assert!(kept[0].get("ts").is_none());
        assert_eq!(stale, 2);
        assert_eq!(outside, 1);
    }

    #[test]
    fn coverage_and_completeness() {
        assert_eq!(coverage(97, 100), Some(0.97));
        assert_eq!(coverage(1, 0), None);
        assert!(is_complete(Some(0.97), 0.97));
        assert!(!is_complete(Some(0.96), 0.97));
        assert!(!is_complete(None, 0.97));
    }

    #[test]
    fn history_days_only_real_snapshots() {
        let dates: Vec<String> = ["20261201", "20261202", "20261224", "bad", "20261203"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            history_days(&dates, "20261224", 5),
            vec!["20261203", "20261202", "20261201"]
        );
        assert!(history_days(&dates, "20261201", 5).is_empty());
    }

    #[test]
    fn sort_puts_nulls_last_in_both_directions() {
        let items = vec![
            row(&[("gap_pct", json!(1.0)), ("code", json!("b"))]),
            row(&[("gap_pct", Value::Null), ("code", json!("z"))]),
            row(&[("gap_pct", json!(3.0)), ("code", json!("a"))]),
        ];
        let desc = sort_items(items.clone(), "gap_pct", true);
        assert_eq!(desc[0]["gap_pct"], 3.0);
        assert_eq!(desc[1]["gap_pct"], 1.0);
        assert!(desc[2]["gap_pct"].is_null());
        let asc = sort_items(items, "gap_pct", false);
        assert_eq!(asc[0]["gap_pct"], 1.0);
        assert!(asc[2]["gap_pct"].is_null());
    }

    #[test]
    fn daily_stat_skips_dirty_values() {
        let rows = vec![
            row(&[
                ("gap_pct", json!(1.0)),
                ("amount", json!(100.0)),
                ("vol", json!(10.0)),
            ]),
            row(&[
                ("gap_pct", json!("bad")),
                ("amount", Value::Null),
                ("vol", json!(5.0)),
            ]),
        ];
        let st = daily_stat_of("20261224", &rows);
        assert_eq!(st["count"], 2);
        assert_eq!(st["avg_gap"], 1.0);
        assert_eq!(st["gap_up"], 1);
        assert_eq!(st["total_amount"], 100.0);
        assert_eq!(st["total_vol"], 15.0);
    }

    #[test]
    fn band_scores_thresholds() {
        assert_eq!(band(Some(1.0), &[(2.0, 10.0), (INF, 20.0)]), Some(10.0));
        assert_eq!(band(Some(5.0), &[(2.0, 10.0), (INF, 20.0)]), Some(20.0));
        assert_eq!(band(None, &[(2.0, 10.0)]), None);
        assert_eq!(band(Some(f64::NAN), &[(2.0, 10.0)]), None);
    }

    #[test]
    fn limit_prices_round_to_cents() {
        assert_eq!(limit_up_price_of(Some(10.0), "600000"), Some(11.0));
        assert_eq!(limit_up_price_of(Some(10.0), "300001"), Some(12.0));
        assert_eq!(limit_down_price_of(Some(10.0), "600000"), Some(9.0));
        assert_eq!(limit_up_price_of(None, "600000"), None);
    }

    #[test]
    fn price_features_use_only_past_bars() {
        let rows: Vec<RowMap> = (1..=6)
            .map(|d| {
                row(&[
                    ("date", json!(format!("2026120{d}"))),
                    ("close", json!(10.0 + d as f64)),
                    ("high", json!(10.5 + d as f64)),
                ])
            })
            .collect();
        let all = price_features("600000", &rows, None);
        assert_eq!(all["kline_n"], 6);
        assert_eq!(all["ret_5d"], 0.4545);
        let past = price_features("600000", &rows, Some("20261204"));
        assert_eq!(past["kline_n"], 3);
        assert_eq!(past["ret_1d"], 0.0833);
    }

    #[test]
    fn aqs_v2_fixed_scale_and_flags() {
        let item = row(&[
            ("code", json!("600000")),
            ("name", json!("浦发银行")),
            ("gap_pct", json!(1.0)),
            ("amount", json!(5e7)),
            ("pre_close", json!(10.0)),
            ("price", json!(10.1)),
        ]);
        let res = aqs_v2(&item, &HashMap::new(), NEUTRAL_FILL);
        assert!(res["aqs_rankable"] == false); // 历史维度全缺，覆盖度不足
        assert_eq!(res["aqs_liquidity_ok"], true);
        assert_eq!(res["aqs_tradable"], true);
        assert!(res["aqs_candidate"] == false);
        assert!(res["aqs_score"].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn batch_assigns_percentile_within_rankable() {
        let mut items: Vec<RowMap> = Vec::new();
        for (k, code) in ["600000", "600001", "600002"].iter().enumerate() {
            let mut it = row(&[
                ("code", json!(code)),
                ("gap_pct", json!(k as f64 + 1.0)),
                ("amount", json!(5e7)),
                ("pre_close", json!(10.0)),
                ("price", json!(10.1)),
            ]);
            for (n, key) in [
                "ret_1d",
                "ret_3d",
                "ret_5d",
                "ret_10d",
                "ret_20d",
                "close_vs_ma5",
                "dist_20d_high",
            ]
            .iter()
            .enumerate()
            {
                it.insert(key.to_string(), json!(0.01 + 0.001 * (k + n) as f64));
            }
            it.insert("limit_up_streak".into(), json!(0));
            it.insert("volatility_10d".into(), json!(0.02));
            it.insert("volatility_20d".into(), json!(0.02));
            it.insert("vol_vs5".into(), json!(2.0));
            it.insert("vol_vs5_n".into(), json!(5));
            it.insert("amount_ffmv_pct".into(), json!(0.05));
            it.insert("gap_chg_pp".into(), json!(1.0));
            it.insert("board_gap_pct".into(), json!(0.8));
            it.insert("excess_ret_5d".into(), json!(0.01));
            items.push(it);
        }
        aqs_v2_batch(&mut items, NEUTRAL_FILL);
        let rankable = items.iter().filter(|i| i["aqs_rankable"] == true).count();
        assert_eq!(rankable, 3);
        let ranks: Vec<i64> = items
            .iter()
            .map(|i| i["aqs_rank"].as_i64().unwrap())
            .collect();
        assert!(ranks.iter().all(|r| (1..=3).contains(r)));
        assert!(items.iter().all(|i| i["aqs_pct"].as_f64().is_some()));
    }

    #[test]
    fn spearman_detects_monotonic_relation() {
        assert_eq!(
            spearman_ic(&[1.0, 2.0, 3.0, 4.0], &[2.0, 4.0, 6.0, 8.0]),
            Some(1.0)
        );
        assert_eq!(
            spearman_ic(&[1.0, 2.0, 3.0, 4.0], &[8.0, 6.0, 4.0, 2.0]),
            Some(-1.0)
        );
        assert_eq!(spearman_ic(&[1.0, 2.0], &[1.0, 2.0]), None);
    }

    #[test]
    fn validation_summary_counts_days_and_groups() {
        let rows: Vec<RowMap> = (0..5)
            .map(|k| {
                row(&[
                    ("date", json!("20261201")),
                    ("score", json!(k as f64)),
                    ("decile", json!(if k < 2 { 1 } else { 5 })),
                    ("candidate", json!(k >= 3)),
                    ("ret", json!(k as f64 - 1.5)),
                    ("mfe", json!(2.0)),
                    ("mae", json!(-1.0)),
                ])
            })
            .collect();
        let s = validation_summary(&rows);
        assert_eq!(s["days"], 1);
        assert_eq!(s["samples"], 5);
        assert_eq!(s["from"], "20261201");
        assert!(s["groups"].get("1").is_some());
        assert!(s["groups"].get("5").is_some());
        assert_eq!(s["small_sample"], true);
    }
}
