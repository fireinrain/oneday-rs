//! 玄学/五行模块（对齐 `app/routers/xuanxue.py`）。
pub mod calendar;
pub mod daily;
pub mod engine;
pub mod lunar;
pub mod predictor;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::extract::{ApiPath, ApiQuery};
use crate::response::success;
use crate::state::AppState;
use std::collections::HashMap;

type CodeKlineMap = HashMap<String, HashMap<String, (Option<f64>, Option<f64>)>>;

/// Python `round(x, 2)`（精确十进制 ties-to-even）。
fn py_round2(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.2}").parse::<f64>().unwrap_or(x)
}

/// 行业 → 五行（与源 `xuanxue.industry_wx.INDUSTRY_WX` 逐项一致，共 115 项）。
pub const INDUSTRY_WX: [(&str, &str); 115] = [
    ("IT服务Ⅱ", "火"),
    ("一般零售", "水"),
    ("专业工程", "土"),
    ("专业服务", "土"),
    ("专业连锁", "水"),
    ("专用设备", "金"),
    ("中药Ⅱ", "木"),
    ("乘用车", "金"),
    ("互联网电", "火"),
    ("休闲食品", "水"),
    ("元件", "火"),
    ("光伏设备", "火"),
    ("光学光电", "火"),
    ("其他家电", "火"),
    ("其他电子", "火"),
    ("其他电源", "火"),
    ("养殖业", "木"),
    ("军工电子", "火"),
    ("农产品加", "木"),
    ("农化制品", "木"),
    ("冶钢原料", "金"),
    ("出版", "木"),
    ("动物保健", "木"),
    ("包装印刷", "木"),
    ("化妆品", "木"),
    ("化学制品", "火"),
    ("化学制药", "木"),
    ("化学原料", "木"),
    ("化学纤维", "木"),
    ("医疗器械", "木"),
    ("医疗服务", "木"),
    ("医药商业", "木"),
    ("半导体", "火"),
    ("厨卫电器", "火"),
    ("商用车", "金"),
    ("地面兵装", "火"),
    ("基础建设", "土"),
    ("塑料", "木"),
    ("多元金融", "金"),
    ("家居用品", "木"),
    ("家电零部", "火"),
    ("小家电", "火"),
    ("小金属", "金"),
    ("工业金属", "金"),
    ("工程咨询", "土"),
    ("工程机械", "土"),
    ("广告营销", "火"),
    ("影视院线", "火"),
    ("房地产开", "土"),
    ("房地产服", "土"),
    ("房屋建设", "土"),
    ("摩托车及", "金"),
    ("教育", "木"),
    ("数字媒体", "火"),
    ("文娱用品", "木"),
    ("旅游及景", "木"),
    ("旅游零售", "木"),
    ("普钢", "金"),
    ("服装家纺", "木"),
    ("林业Ⅱ", "木"),
    ("橡胶", "木"),
    ("水泥", "土"),
    ("汽车服务", "金"),
    ("汽车零部", "金"),
    ("油服工程", "火"),
    ("消费电子", "火"),
    ("渔业", "木"),
    ("游戏Ⅱ", "火"),
    ("炼化及贸", "火"),
    ("焦炭Ⅱ", "火"),
    ("煤炭开采", "土"),
    ("照明设备", "火"),
    ("燃气Ⅱ", "火"),
    ("物流", "水"),
    ("环保设备", "土"),
    ("环境治理", "水"),
    ("玻璃玻纤", "土"),
    ("生物制品", "木"),
    ("电力", "火"),
    ("电子化学", "火"),
    ("电机Ⅱ", "火"),
    ("电池", "火"),
    ("电网设备", "火"),
    ("电视广播", "火"),
    ("白酒Ⅱ", "水"),
    ("种植业", "木"),
    ("纺织制造", "木"),
    ("综合Ⅱ", "水"),
    ("自动化设", "水"),
    ("航海装备", "火"),
    ("航空装备", "火"),
    ("航运港口", "金"),
    ("装修建材", "土"),
    ("装修装饰", "土"),
    ("计算机设", "火"),
    ("证券Ⅱ", "金"),
    ("调味发酵", "水"),
    ("贵金属", "金"),
    ("轨交设备", "金"),
    ("软件开发", "火"),
    ("通信服务", "火"),
    ("通信设备", "火"),
    ("通用设备", "金"),
    ("造纸", "木"),
    ("酒店餐饮", "木"),
    ("金属新材", "金"),
    ("铁路公路", "金"),
    ("非白酒", "水"),
    ("非金属材", "金"),
    ("风电设备", "火"),
    ("食品加工", "水"),
    ("饮料乳品", "水"),
    ("饰品", "木"),
    ("饲料", "木"),
    ("黑色家电", "火"),
];

/// 行业 → 五行；未收录返回 None。
pub fn industry_wx(industry: &str) -> Option<&'static str> {
    INDUSTRY_WX
        .iter()
        .find(|(k, _)| *k == industry)
        .map(|(_, v)| *v)
}

/// 五行 → 行业清单。
pub fn wx_industries(wx: &str) -> Vec<&'static str> {
    INDUSTRY_WX
        .iter()
        .filter(|(_, w)| *w == wx)
        .map(|(k, _)| *k)
        .collect()
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/xuanxue/industries", get(industries))
        .route("/api/xuanxue/calendar", get(calendar_route))
        .route("/api/xuanxue/calendar/month", get(calendar_month))
        .route("/api/xuanxue/stock/{date}", get(stock_route))
        .merge(engine::router())
        .merge(predictor::router())
}

/// 量比 + 5 日涨幅（全本地日 K）。
async fn kline_5d(
    state: &AppState,
    codes: &[String],
    date: &str,
) -> crate::error::AppResult<std::collections::HashMap<String, Value>> {
    use std::collections::HashMap;
    let mut out: HashMap<String, Value> = HashMap::new();
    let mut codes: Vec<String> = crate::codes::drop_bj_codes(codes);
    codes.sort();
    codes.dedup();
    if codes.is_empty() {
        return Ok(out);
    }
    let prev_rows = crate::db::fetch_all(
        &state.db,
        "SELECT DISTINCT date FROM daily_kline WHERE date < ? ORDER BY date DESC LIMIT 5",
        &[crate::db::DbVal::text(date)],
    )
    .await?;
    let prev: Vec<String> = prev_rows
        .into_iter()
        .filter_map(|r| r.get("date").and_then(Value::as_str).map(str::to_string))
        .collect();
    if prev.len() < 5 {
        return Ok(out);
    }
    // Python `prev` 为降序，取 `prev[-1]`（最旧的 prior day）作为区间起点与基准日。
    let start_d = prev.last().cloned().unwrap_or_else(|| date.to_string());
    let mut rows_map = crate::store::get_kline_series_many_adjust(
        &state.db,
        &codes,
        &start_d,
        date,
        &["code", "date", "close", "volume"],
        "qfq",
    )
    .await?;
    let mut by_code: CodeKlineMap = HashMap::new();
    for c in &codes {
        if let Some(rows) = rows_map.remove(c) {
            let mut m = HashMap::new();
            for r in rows {
                let d = r
                    .get("date")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if d != date && !prev.contains(&d) {
                    continue;
                }
                let close = r.get("close").and_then(Value::as_f64);
                let vol = r.get("volume").and_then(Value::as_f64);
                m.insert(d, (close, vol));
            }
            by_code.insert(c.clone(), m);
        }
    }
    let base_day = prev.last().cloned().unwrap_or_default();
    for (c, m) in by_code {
        let Some((Some(cur_close), cur_vol)) = m.get(date).copied() else {
            continue;
        };
        if cur_close == 0.0 {
            continue;
        }
        let vols: Vec<f64> = prev
            .iter()
            .filter_map(|d| m.get(d).and_then(|(_, v)| *v).filter(|v| *v != 0.0))
            .collect();
        let mean = if vols.is_empty() {
            0.0
        } else {
            vols.iter().sum::<f64>() / vols.len() as f64
        };
        let base_close = m.get(&base_day).and_then(|(c, _)| *c).unwrap_or(0.0);
        let vol_ratio = if mean > 0.0 && cur_vol.unwrap_or(0.0) != 0.0 {
            Some(py_round2(cur_vol.unwrap_or(0.0) / mean))
        } else {
            None
        };
        let chg5 = if base_close > 0.0 {
            Some(py_round2((cur_close / base_close - 1.0) * 100.0))
        } else {
            None
        };
        out.insert(c, json!({"vol_ratio": vol_ratio, "chg5": chg5}));
    }
    Ok(out)
}

/// 当日涨停池按行业→五行分组，返回每只股票的五行归属 + 量比/5 日涨幅。
async fn stock_route(
    State(state): State<AppState>,
    ApiPath(date): ApiPath<String>,
    ApiQuery(q): ApiQuery<WxQuery>,
) -> AppResult<Json<Value>> {
    let pool = crate::store::get_pool(&state.db, "limit_up", &date, &date)
        .await
        .map_err(|e| AppError::bad_gateway(format!("涨停池读取失败: {}", e.message())))?;
    if pool.is_empty() {
        return Err(AppError::not_found(format!("{date} 无涨停池数据")));
    }
    let mut pool = pool;
    crate::codes::retain_non_bj_rows(&mut pool, &["code"]);
    let codes: Vec<String> = pool
        .iter()
        .filter_map(|r| r.get("code").and_then(Value::as_str).map(str::to_string))
        .collect();
    let metrics = kline_5d(&state, &codes, &date).await.unwrap_or_default();
    let mut groups: std::collections::HashMap<&'static str, Vec<Value>> =
        ["金", "木", "水", "火", "土"]
            .iter()
            .map(|k| (*k, Vec::new()))
            .collect();
    for r in &pool {
        let industry = r.get("industry").and_then(Value::as_str).unwrap_or("");
        let Some(w) = industry_wx(industry) else {
            continue;
        };
        let code = r.get("code").and_then(Value::as_str).unwrap_or("");
        let m = metrics.get(code);
        groups.entry(w).or_default().push(json!({
            "code": r.get("code").cloned().unwrap_or(Value::Null),
            "name": r.get("name").cloned().unwrap_or(Value::Null),
            "pct": r.get("pct").cloned().unwrap_or(Value::Null),
            "consecutive": r.get("consecutive").cloned().unwrap_or(Value::Null),
            "industry": r.get("industry").cloned().unwrap_or(Value::Null),
            "vol_ratio": m.and_then(|v| v.get("vol_ratio")).cloned().unwrap_or(Value::Null),
            "chg5": m.and_then(|v| v.get("chg5")).cloned().unwrap_or(Value::Null),
        }));
    }
    for list in groups.values_mut() {
        list.sort_by_key(|x| -x.get("consecutive").and_then(Value::as_i64).unwrap_or(0));
    }
    let wx =
        q.wx.filter(|w| ["金", "木", "水", "火", "土"].contains(&w.as_str()));
    let groups_val: serde_json::Map<String, Value> = groups
        .iter()
        .map(|(k, v)| ((*k).to_string(), Value::Array(v.clone())))
        .collect();
    let mut payload = serde_json::Map::new();
    payload.insert("date".into(), Value::from(date.clone()));
    payload.insert("groups".into(), Value::Object(groups_val));
    match &wx {
        Some(w) => {
            let list = groups.get(w.as_str()).cloned().unwrap_or_default();
            payload.insert("total".into(), json!(list.len()));
            payload.insert("wx".into(), Value::Array(list));
        }
        None => {
            payload.insert(
                "total".into(),
                json!(groups.values().map(Vec::len).sum::<usize>()),
            );
        }
    }
    Ok(success(Value::Object(payload)))
}

#[derive(Debug, Deserialize, Default)]
struct WxQuery {
    #[serde(default)]
    wx: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct MonthQuery {
    #[serde(default)]
    month: Option<String>,
}

/// 整月玄学日历：每日要素 + 当日涨停数（有涨停池当日自动标注）。
async fn calendar_month(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<MonthQuery>,
) -> AppResult<Json<Value>> {
    let raw = q
        .month
        .ok_or_else(|| AppError::unprocessable("month: Field required"))?;
    // Q-011：`month` 须为合法 YYYYMM；与 Python 源统一为 422 校验错误（不再泄漏为 500）。
    if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::unprocessable(
            "month: String should match pattern '^\\d{6}$'",
        ));
    }
    let y: i32 = raw[0..4]
        .parse()
        .map_err(|_| AppError::unprocessable("month: Input should be a valid month"))?;
    let m: u32 = raw[4..6]
        .parse()
        .map_err(|_| AppError::unprocessable("month: Input should be a valid month"))?;
    if !(1800..=2200).contains(&y) || !(1..=12).contains(&m) {
        return Err(AppError::unprocessable(
            "month: Input should be a valid month",
        ));
    }
    let first = chrono::NaiveDate::from_ymd_opt(y, m, 1)
        .ok_or_else(|| AppError::unprocessable("month: Input should be a valid month"))?;
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let dim: i64 = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => unreachable!(),
    };
    let start = first.format("%Y%m%d").to_string();
    let end = (first + chrono::Duration::days(dim - 1))
        .format("%Y%m%d")
        .to_string();
    // 统计窗口内每个交易日的涨停家数（Q-012：已与 Python 源同步修复为真实计数；
    // 源原字典推导式 bug 已修复为显式累加）。
    let mut zt_dates: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    if let Ok(pool) = crate::store::get_pool(&state.db, "limit_up", &start, &end).await {
        for r in pool {
            if let Some(d) = r.get("date").and_then(Value::as_str) {
                *zt_dates.entry(d.to_string()).or_insert(0) += 1;
            }
        }
    }
    let mut days: Vec<Value> = Vec::new();
    for offset in 0..dim {
        let cursor = first + chrono::Duration::days(offset);
        let d = cursor.format("%Y%m%d").to_string();
        if let Some(mut c) = daily::daily(cursor) {
            if let Value::Object(ref mut obj) = c {
                obj.insert(
                    "zt_count".into(),
                    Value::from(zt_dates.get(&d).copied().unwrap_or(0)),
                );
            }
            days.push(c);
        }
    }
    Ok(success(json!({"month": raw, "days": days})))
}

#[derive(Debug, Deserialize, Default)]
struct CalendarQuery {
    #[serde(default)]
    date: Option<String>,
}

/// 逐日玄学日历要素（干支/纳音/建除/旬空/月令旺相）。
async fn calendar_route(
    State(_state): State<AppState>,
    ApiQuery(q): ApiQuery<CalendarQuery>,
) -> AppResult<Json<Value>> {
    let raw = q
        .date
        .ok_or_else(|| AppError::unprocessable("date: Field required"))?;
    if raw.len() != 8 || !raw.chars().all(|c| c.is_ascii_digit()) {
        return Err(AppError::unprocessable(
            r"date: String should match pattern '^\d{8}$'",
        ));
    }
    let date = crate::time::parse_ymd(&raw)
        .ok_or_else(|| AppError::unprocessable("date: Input should be a valid date"))?;
    let v = daily::daily(date).ok_or_else(|| AppError::bad_request("日期超出农历数据范围"))?;
    Ok(success(v))
}

#[derive(Debug, Deserialize, Default)]
struct IndustriesQuery {
    #[serde(default)]
    wx: Option<String>,
}

async fn industries(
    State(_state): State<AppState>,
    ApiQuery(q): ApiQuery<IndustriesQuery>,
) -> AppResult<Json<Value>> {
    if let Some(wx) = q.wx.as_deref().filter(|x| !x.is_empty()) {
        if !["金", "木", "水", "火", "土"].contains(&wx) {
            return Err(AppError::unprocessable(
                "wx: String should match pattern '^[金木水火土]$'",
            ));
        }
    }
    let wx = q.wx.filter(|x| !x.is_empty());
    let table: serde_json::Map<String, Value> = INDUSTRY_WX
        .iter()
        .filter(|(_, w)| wx.as_deref().map(|x| x == *w).unwrap_or(true))
        .map(|(k, v)| (k.to_string(), Value::from(*v)))
        .collect();
    Ok(success(json!({"total": table.len(), "indices": table})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_matches_source_size_and_values() {
        assert_eq!(INDUSTRY_WX.len(), 115);
        assert_eq!(industry_wx("半导体"), Some("火"));
        assert_eq!(industry_wx("白酒Ⅱ"), Some("水"));
        assert_eq!(industry_wx("不存在"), None);
        assert_eq!(wx_industries("水").len(), 12);
    }
}
