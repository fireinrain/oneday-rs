//! 五行候选预测器（对齐 `app/xuanxue/predictor.py`）。
//!
//! 事前候选 + 五行共振打分 + 次日结算验证，全部基于本地日 K 与涨停池。
use std::collections::{HashMap, HashSet};

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::AnyPool;

use crate::db::{self, DbVal, RowMap};
use crate::error::{AppError, AppResult};
use crate::extract::ApiQuery;
use crate::response::success;
use crate::state::AppState;
use crate::store;

use super::daily;
use super::industry_wx;

const K_VOLRAT: f64 = 1.2;
const K_TOP: usize = 12;
const K_ONLY_ZT: bool = true;

/// Python `round(x, digits)`：对二进制浮点的精确十进制值做 ties-to-even，
/// 不能用 `x * 10^d` 后取整（会引入额外乘法误差，如 `2.675`）。
fn py_round(x: f64, digits: i32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    // digits 在本模块恒为 >= 0
    let d = digits.max(0) as usize;
    format!("{x:.d$}").parse::<f64>().unwrap_or(x)
}

/// `end` 之前最近 `n` 个有日 K 的交易日，降序；`exclusive` 时不含 `end`。
async fn kline_dates_before(
    pool: &AnyPool,
    end: &str,
    n: i64,
    exclusive: bool,
) -> AppResult<Vec<String>> {
    let sql = if exclusive {
        "SELECT DISTINCT date FROM daily_kline WHERE date < ? ORDER BY date DESC LIMIT ?"
    } else {
        "SELECT DISTINCT date FROM daily_kline WHERE date <= ? ORDER BY date DESC LIMIT ?"
    };
    let rows = db::fetch_all(pool, sql, &[DbVal::text(end), DbVal::int(n)]).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect())
}

#[derive(Debug, Clone)]
struct KLineDay {
    close: f64,
    open: f64,
    high: f64,
    low: f64,
    raw_close: f64,
    volume: f64,
    amount: f64,
    turnover: f64,
}

/// 批量取若干交易日全市场日 K，保持 SQL 行序（Python dict 插入序）。
async fn day_kline(
    pool: &AnyPool,
    dates: &[String],
) -> AppResult<HashMap<String, Vec<(String, KLineDay)>>> {
    let mut out: HashMap<String, Vec<(String, KLineDay)>> = HashMap::new();
    if dates.is_empty() {
        return Ok(out);
    }
    let ph = vec!["?"; dates.len()].join(",");
    let binds: Vec<DbVal> = dates.iter().map(DbVal::text).collect();
    let rows = db::fetch_all(
        pool,
        &format!(
            "SELECT date, code, close, open, high, low, volume, amount, turnover \
             FROM daily_kline WHERE date IN ({ph})"
        ),
        &binds,
    )
    .await?;
    for r in rows {
        let Some(d) = r.get("date").and_then(Value::as_str) else {
            continue;
        };
        let Some(c) = r.get("code").and_then(Value::as_str) else {
            continue;
        };
        if crate::codes::is_bj_code(c) {
            continue;
        }
        let num = |k: &str| r.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        out.entry(d.to_string()).or_default().push((
            c.to_string(),
            KLineDay {
                close: num("close"),
                open: num("open"),
                high: num("high"),
                low: num("low"),
                raw_close: num("close"),
                volume: num("volume"),
                amount: num("amount"),
                turnover: num("turnover"),
            },
        ));
    }
    let all_codes: Vec<String> = {
        let mut set = HashSet::new();
        for rows in out.values() {
            for (c, _) in rows {
                set.insert(c.clone());
            }
        }
        set.into_iter().collect()
    };
    if !all_codes.is_empty() {
        let sm = crate::store::load_factor_series(pool, &all_codes)
            .await
            .unwrap_or_default();
        for (d, rows) in out.iter_mut() {
            for (c, k) in rows.iter_mut() {
                if let Some(series) = sm.get(c) {
                    if !series.is_empty() {
                        let f = series.at(d);
                        let anchor = series.latest();
                        k.close = crate::adjust::adjust_price(Some(k.raw_close), f, "qfq", anchor)
                            .unwrap_or(k.close);
                        k.open = crate::adjust::adjust_price(Some(k.open), f, "qfq", anchor)
                            .unwrap_or(k.open);
                        k.high = crate::adjust::adjust_price(Some(k.high), f, "qfq", anchor)
                            .unwrap_or(k.high);
                        k.low = crate::adjust::adjust_price(Some(k.low), f, "qfq", anchor)
                            .unwrap_or(k.low);
                    }
                }
            }
        }
    }
    Ok(out)
}

async fn names_map(pool: &AnyPool) -> HashMap<String, String> {
    store::get_stock_list(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            Some((
                r.get("code")?.as_str()?.to_string(),
                r.get("name")?.as_str()?.to_string(),
            ))
        })
        .collect()
}

/// 一次批量取各股截至 `end` 的日 K，算 60 日高点位置% + MA20 斜率%；K 线 <21 根返回空。
async fn tech_metrics(
    pool: &AnyPool,
    codes: &[String],
    end: &str,
) -> AppResult<HashMap<String, (f64, f64, f64)>> {
    let mut out = HashMap::new();
    if codes.is_empty() {
        return Ok(out);
    }
    let dates = kline_dates_before(pool, end, 120, false).await?;
    let Some(st) = dates.last().cloned() else {
        return Ok(out);
    };
    let rows_map = crate::store::get_kline_series_many_adjust(
        pool,
        codes,
        &st,
        end,
        &["code", "date", "close", "high"],
        "qfq",
    )
    .await?;
    let mut by_code: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
    for (c, list) in rows_map {
        for r in list {
            by_code.entry(c.clone()).or_default().push((
                r.get("close").and_then(Value::as_f64).unwrap_or(0.0),
                r.get("high").and_then(Value::as_f64).unwrap_or(0.0),
            ));
        }
    }
    for (c, k) in by_code {
        let closes: Vec<f64> = k.iter().map(|x| x.0).collect();
        if closes.len() < 21 {
            continue;
        }
        let cur = *closes.last().unwrap_or(&0.0);
        let tail = if k.len() >= 60 {
            &k[k.len() - 60..]
        } else {
            &k[..]
        };
        let hi60 = tail.iter().map(|x| x.1).fold(0.0_f64, f64::max);
        let ma20 = closes[closes.len() - 20..].iter().sum::<f64>() / 20.0;
        let ma20_3 = if closes.len() >= 23 {
            closes[closes.len() - 23..closes.len() - 3]
                .iter()
                .sum::<f64>()
                / 20.0
        } else {
            closes[3..23.min(closes.len())].iter().sum::<f64>() / 20.0
        };
        let pos60 = if hi60 > 0.0 { cur / hi60 * 100.0 } else { 0.0 };
        let slope = if ma20_3 > 0.0 {
            (ma20 - ma20_3) / ma20_3 * 100.0
        } else {
            0.0
        };
        out.insert(
            c,
            (py_round(pos60, 1), py_round(slope, 2), py_round(hi60, 2)),
        );
    }
    Ok(out)
}

fn f(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}
fn sm<'a>(v: &'a RowMap, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}
fn fm(v: &RowMap, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}

/// 预测日 `date` 的五行候选池。
/// 对齐源 `app/xuanxue/calendar.py::_solar` 的日期拆解：
/// `y, m, d = int(ymd[:4]), int(ymd[4:6]), int(ymd[6:8])`，
/// 非法输入在源中抛 ValueError（由路由包装成 500「预测失败: ...」/「结算失败: ...」）。
pub fn py_parse_ymd(ymd: &str) -> Result<NaiveDate, AppError> {
    let chars: Vec<char> = ymd.chars().collect();
    let part = |a: usize, b: usize| -> String { chars.iter().skip(a).take(b - a).collect() };
    let parse = |s: &str| -> Result<i64, AppError> {
        s.trim()
            .parse::<i64>()
            .map_err(|_| AppError::Other(format!("invalid literal for int() with base 10: '{s}'")))
    };
    let y = parse(&part(0, 4))?;
    let m = parse(&part(4, 6))?;
    let d = parse(&part(6, 8))?;
    if !(1..=12).contains(&m) {
        return Err(AppError::Other(format!("wrong month {m}")));
    }
    if !(1..=9999).contains(&y) {
        return Err(AppError::Other(format!("wrong year {y}")));
    }
    NaiveDate::from_ymd_opt(y as i32, m as u32, d as u32)
        .ok_or_else(|| AppError::Other(format!("wrong day {d}")))
}

pub async fn predictions(state: &AppState, date: &str) -> AppResult<Value> {
    let ds = kline_dates_before(&state.db, date, 1, true).await?;
    let Some(base) = ds.first().cloned() else {
        return Ok(json!({"date": date, "error": "无前一日行情", "total": 0, "candidates": []}));
    };
    let prev_dates = kline_dates_before(&state.db, &base, 6, false).await?;
    if prev_dates.len() < 2 {
        return Ok(
            json!({"date": date, "base": base, "error": "基准不足", "total": 0, "candidates": []}),
        );
    }
    let y_prev = &prev_dates[1];
    let avg_dates = &prev_dates[1..];

    let kline = day_kline(&state.db, &prev_dates).await?;
    let base_rows = kline.get(&base).cloned().unwrap_or_default();
    let y_prev_close: HashMap<&str, f64> = kline
        .get(y_prev)
        .map(|v| v.iter().map(|(c, k)| (c.as_str(), k.close)).collect())
        .unwrap_or_default();
    let mut avg_vol: HashMap<String, Vec<f64>> = HashMap::new();
    for d_ in avg_dates {
        if let Some(rows) = kline.get(d_) {
            for (c, k) in rows {
                avg_vol.entry(c.clone()).or_default().push(k.volume);
            }
        }
    }

    let zt_rows = store::get_pool(&state.db, "limit_up", &base, &base).await?;
    let mut zt_meta: Vec<(String, RowMap)> = Vec::new();
    let mut zt_seen = HashSet::new();
    for r in &zt_rows {
        if let Some(c) = r.get("code").and_then(Value::as_str) {
            if zt_seen.insert(c.to_string()) {
                zt_meta.push((c.to_string(), r.clone()));
            }
        }
    }

    let mut cands: Vec<Value> = Vec::new();
    for (c, meta) in &zt_meta {
        let Some(kv) = base_rows.iter().find(|(code, _)| code == c).map(|(_, k)| k) else {
            continue;
        };
        let mean = avg_vol
            .get(c)
            .map(|v| v.iter().sum::<f64>() / v.len() as f64)
            .unwrap_or(0.0);
        let vr = if mean > 0.0 { kv.volume / mean } else { 0.0 };
        let pct = fm(meta, "pct").unwrap_or(0.0);
        cands.push(json!({
            "code": c,
            "name": sm(meta, "name"),
            "pct": py_round(pct, 2),
            "close": kv.raw_close,
            "raw_close": kv.raw_close,
            "close_qfq": py_round(kv.close, 3),
            "vol_ratio": py_round(vr, 2),
            "turnover": meta.get("turnover").cloned().unwrap_or(Value::Null),
            "amount": meta.get("amount").cloned().unwrap_or(Value::Null),
            "consecutive": meta.get("consecutive").cloned().unwrap_or(Value::Null),
            "industry": sm(meta, "industry"),
            "wx": "",
            "tier": 3,
            "src": "zt",
        }));
    }
    if !K_ONLY_ZT {
        for (c, v) in &base_rows {
            if zt_seen.contains(c) {
                continue;
            }
            let Some(yc) = y_prev_close.get(c.as_str()).copied().filter(|x| *x > 0.0) else {
                continue;
            };
            let pct = (v.close - yc) / yc * 100.0;
            if pct < 5.0 {
                continue;
            }
            let mean = avg_vol
                .get(c)
                .map(|v| v.iter().sum::<f64>() / v.len() as f64)
                .unwrap_or(0.0);
            let vr = if mean > 0.0 { v.volume / mean } else { 0.0 };
            cands.push(json!({
                "code": c,
                "pct": py_round(pct, 2),
                "close": v.raw_close,
                "raw_close": v.raw_close,
                "close_qfq": py_round(v.close, 3),
                "vol_ratio": py_round(vr, 2),
                "turnover": v.turnover,
                "amount": v.amount,
                "name": "",
                "industry": "",
                "wx": "",
                "tier": 3,
                "consecutive": Value::Null,
                "src": "strong",
            }));
        }
    }

    cands.retain(|c| f(c, "vol_ratio").unwrap_or(0.0) >= K_VOLRAT);
    if K_ONLY_ZT {
        cands.retain(|c| s(c, "src") == "zt");
    }

    let names = names_map(&state.db).await;
    for c in &mut cands {
        let name = s(c, "name").to_string();
        let code = s(c, "code").to_string();
        let wx = industry_wx(s(c, "industry")).unwrap_or("").to_string();
        if let Value::Object(ref mut o) = c {
            if name.is_empty() {
                if let Some(n) = names.get(&code) {
                    o.insert("name".into(), Value::from(n.clone()));
                }
            }
            o.insert("wx".into(), Value::from(wx));
        }
    }

    let codes: Vec<String> = cands.iter().map(|c| s(c, "code").to_string()).collect();
    let tech = tech_metrics(&state.db, &codes, &base).await?;
    let mut dropped: Vec<Value> = Vec::new();
    let mut keep: Vec<Value> = Vec::new();
    for mut c in cands {
        let code = s(&c, "code");
        let (pos60, slope, h60) = tech.get(code).copied().unwrap_or((0.0, 0.0, 0.0));
        let has_tech = tech.contains_key(code);
        if let Value::Object(ref mut o) = c {
            o.insert(
                "pos60".into(),
                if has_tech { json!(pos60) } else { Value::Null },
            );
            o.insert(
                "ma20_slope".into(),
                if has_tech { json!(slope) } else { Value::Null },
            );
            o.insert(
                "h60".into(),
                if has_tech { json!(h60) } else { Value::Null },
            );
        }
        if has_tech && pos60 >= 96.0 && f(&c, "pct").unwrap_or(0.0) < 9.5 {
            if let Value::Object(ref mut o) = c {
                o.insert("dropped".into(), json!(true));
                o.insert(
                    "drop_reason".into(),
                    Value::from("高位滞涨: 60日高点内96%+且昨日未封板，疑似反抽出货"),
                );
            }
            dropped.push(c);
        } else {
            keep.push(c);
        }
    }
    let mut cands = keep;

    let d = py_parse_ymd(date)?;
    let cal =
        daily::daily(d).ok_or_else(|| AppError::bad_gateway(format!("{date} 无玄学日历数据")))?;
    let attack: Vec<&str> = cal
        .get("attack_wx")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let avoid: Vec<&str> = cal
        .get("avoid_wx")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let mut wx_cnt: HashMap<&str, i64> = HashMap::new();
    for r in &zt_rows {
        if let Some(w) = industry_wx(sm(r, "industry")) {
            *wx_cnt.entry(w).or_insert(0) += 1;
        }
    }
    let tot: i64 = wx_cnt.values().sum();
    let mut strong: Vec<&str> = ["金", "木", "水", "火", "土"]
        .into_iter()
        .filter(|w| tot > 0 && *wx_cnt.get(w).unwrap_or(&0) as f64 / tot as f64 > 0.2)
        .collect();
    strong.sort_by(|a, b| wx_cnt.get(b).unwrap_or(&0).cmp(wx_cnt.get(a).unwrap_or(&0)));

    for c in &mut cands {
        let wx = s(c, "wx");
        let tier = if wx.is_empty() {
            3
        } else if attack.contains(&wx) && strong.contains(&wx) {
            0
        } else if attack.contains(&wx) {
            1
        } else if strong.contains(&wx) {
            2
        } else {
            3
        };
        let vr_disp = f(c, "vol_ratio").unwrap_or(0.0).min(8.0);
        if let Value::Object(ref mut o) = c {
            o.insert("tier".into(), json!(tier));
            o.insert("vr_disp".into(), json!(vr_disp));
        }
    }

    cands.sort_by(|a, b| {
        let ka = (
            f(a, "tier").unwrap_or(3.0),
            -f(a, "vr_disp").unwrap_or(0.0),
            -f(a, "pct").unwrap_or(0.0),
        );
        let kb = (
            f(b, "tier").unwrap_or(3.0),
            -f(b, "vr_disp").unwrap_or(0.0),
            -f(b, "pct").unwrap_or(0.0),
        );
        ka.0.total_cmp(&kb.0)
            .then_with(|| ka.1.total_cmp(&kb.1))
            .then_with(|| ka.2.total_cmp(&kb.2))
    });

    let tiers = ["共振", "宜攻", "盘面强", "随缘"];
    let mut groups: Map<String, Value> = Map::new();
    for t in tiers {
        groups.insert(t.to_string(), Value::Array(Vec::new()));
    }
    for c in cands.iter().take(K_TOP * 3) {
        let tier = f(c, "tier").unwrap_or(3.0) as usize;
        let key = tiers.get(tier).copied().unwrap_or("随缘");
        if let Some(Value::Array(arr)) = groups.get_mut(key) {
            arr.push(c.clone());
        }
    }

    Ok(json!({
        "date": date,
        "base": base,
        "attack": attack,
        "avoid": avoid,
        "strong": strong,
        "day_ganzhi": cal.get("day_ganzhi").cloned().unwrap_or(Value::Null),
        "day_wx": cal.get("day_wx").cloned().unwrap_or(Value::Null),
        "jianchu": cal.get("jianchu").cloned().unwrap_or(Value::Null),
        "jianchu_grade": cal.get("jianchu_grade").cloned().unwrap_or(Value::Null),
        "zt_total": zt_rows.len(),
        "total": cands.len(),
        "dropped_total": dropped.len(),
        "dropped": dropped.iter().take(K_TOP).cloned().collect::<Vec<_>>(),
        "candidates": cands.iter().take(K_TOP).cloned().collect::<Vec<_>>(),
        "top": cands.iter().filter(|c| f(c, "tier").unwrap_or(3.0) <= 1.0).take(6).cloned().collect::<Vec<_>>(),
        "all": cands,
        "groups": groups,
    }))
}

/// 结算已给候选在 `date` 当天的表现（分母=各票基日收盘），命中=收盘>0。
pub async fn settle(state: &AppState, date: &str, cands: &[Value]) -> AppResult<Value> {
    if cands.is_empty() {
        return Ok(json!({"date": date, "rows": [], "hits": 0, "total": 0, "hit_rate": 0.0}));
    }
    let names = names_map(&state.db).await;
    let mut bases: Vec<String> = cands
        .iter()
        .filter_map(|c| c.get("base").and_then(Value::as_str).map(str::to_string))
        .collect();
    bases.sort();
    bases.dedup();
    let codes: Vec<String> = cands
        .iter()
        .filter_map(|c| c.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();

    let base_k = day_kline(&state.db, &bases).await?;
    let mut base_close: HashMap<(String, String), f64> = HashMap::new();
    for (d_, rows) in &base_k {
        for (c, k) in rows {
            base_close.insert((c.clone(), d_.clone()), k.close);
        }
    }

    let mut kd: HashMap<String, (f64, f64, f64, f64)> = HashMap::new();
    if !codes.is_empty() {
        let ph = vec!["?"; codes.len()].join(",");
        let _ = ph;
        let sm = crate::store::load_factor_series(&state.db, &codes)
            .await
            .unwrap_or_default();
        let rows = db::fetch_all(
            &state.db,
            &format!("SELECT code, open, high, low, close FROM daily_kline WHERE date=? AND code IN ({})", vec!["?"; codes.len()].join(",")),
            &{
                let mut b: Vec<DbVal> = vec![DbVal::text(date)];
                b.extend(codes.iter().map(DbVal::text));
                b
            },
        )
        .await?;
        for r in rows {
            if let Some(c) = r.get("code").and_then(Value::as_str) {
                let series = sm.get(c).cloned().unwrap_or_default();
                let f = series.at(date);
                let anchor = series.latest();
                let adj = |k: &str| {
                    crate::adjust::adjust_price(r.get(k).and_then(Value::as_f64), f, "qfq", anchor)
                        .unwrap_or(0.0)
                };
                kd.insert(
                    c.to_string(),
                    (adj("open"), adj("high"), adj("low"), adj("close")),
                );
            }
        }
    }

    let mut out: Vec<Value> = Vec::new();
    let mut hits = 0usize;
    for c in cands {
        let code = s(c, "code");
        let Some(v) = kd.get(code).copied() else {
            continue;
        };
        let base = s(c, "base");
        let Some(yc) = base_close
            .get(&(code.to_string(), base.to_string()))
            .copied()
            .filter(|x| *x > 0.0)
        else {
            continue;
        };
        let (o, h, l, c_) = v;
        let name = if s(c, "name").is_empty() {
            names.get(code).map(|x| x.as_str()).unwrap_or(code)
        } else {
            s(c, "name")
        };
        let close_pct = py_round((c_ - yc) / yc * 100.0, 2);
        out.push(json!({
            "code": code,
            "name": name,
            "wx": s(c, "wx"),
            "tier": c.get("tier").cloned().unwrap_or(Value::Null),
            "src": s(c, "src"),
            "open_pct": py_round((o - yc) / yc * 100.0, 2),
            "low_pct": py_round((l - yc) / yc * 100.0, 2),
            "high_pct": py_round((h - yc) / yc * 100.0, 2),
            "close_pct": close_pct,
        }));
        if c_ > yc {
            hits += 1;
        }
    }
    out.sort_by(|a, b| {
        f(b, "close_pct")
            .unwrap_or(0.0)
            .total_cmp(&f(a, "close_pct").unwrap_or(0.0))
    });
    let total = out.len();
    Ok(json!({
        "date": date,
        "rows": out,
        "hits": hits,
        "total": total,
        "hit_rate": if total > 0 { py_round(hits as f64 / total as f64, 3) } else { 0.0 },
    }))
}

#[derive(Debug, Deserialize, Default)]
struct DateQuery {
    #[serde(default)]
    date: String,
}

async fn resolve_date(state: &AppState, raw: &str) -> AppResult<String> {
    if !raw.is_empty() {
        return Ok(raw.to_string());
    }
    let ds = store::trading_dates(&state.db).await?;
    ds.last()
        .cloned()
        .ok_or_else(|| AppError::not_found("无数据"))
}

async fn predict_route(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<DateQuery>,
) -> AppResult<Json<Value>> {
    let date = resolve_date(&state, &q.date).await?;
    let data = predictions(&state, &date)
        .await
        .map_err(|e| AppError::Http(500, format!("预测失败: {}", e.message())))?;
    Ok(success(data))
}

async fn settle_route(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<DateQuery>,
) -> AppResult<Json<Value>> {
    let date = resolve_date(&state, &q.date).await?;
    let p = predictions(&state, &date)
        .await
        .map_err(|e| AppError::Http(500, format!("结算失败: {}", e.message())))?;
    let cands: Vec<Value> = p
        .get("all")
        .or_else(|| p.get("candidates"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|mut c| {
            if let Value::Object(ref mut o) = c {
                o.insert("date".into(), Value::from(date.clone()));
                o.insert("base".into(), p.get("base").cloned().unwrap_or(Value::Null));
            }
            c
        })
        .collect();
    let data = settle(&state, &date, &cands)
        .await
        .map_err(|e| AppError::Http(500, format!("结算失败: {}", e.message())))?;
    Ok(success(data))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/xuanxue/predict", get(predict_route))
        .route("/api/xuanxue/settle", get(settle_route))
}

#[cfg(test)]
mod tests {
    use super::py_round;

    // Python round() 在 .5 边界使用银行家舍入；与源对拍时须逐位一致。
    #[test]
    fn py_round_matches_python_banker_rounding() {
        assert_eq!(py_round(0.125, 2), 0.12);
        assert_eq!(py_round(0.375, 2), 0.38);
        assert_eq!(py_round(2.675, 2), 2.67);
        assert_eq!(py_round(0.005, 2), 0.01);
    }
}
