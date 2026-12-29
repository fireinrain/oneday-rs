//! 模块共享的 HTTP 辅助：`@cached` 等价包装。
use axum::Json;
use serde_json::{json, Value};

use crate::error::AppResult;
use crate::state::AppState;

/// Python `round(x, digits)`：对二进制浮点的精确十进制值做 ties-to-even。
///
/// 不能用 `(x * 10^d).round() / 10^d`（乘法会引入额外误差，`.5` 边界与源不一致，
/// 例如 `round(0.0625, 3) == 0.062` 而 `(0.0625*1000).round()/1000 == 0.063`）。
pub fn py_round(x: f64, digits: i32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let d = digits.max(0) as usize;
    format!("{x:.d$}").parse::<f64>().unwrap_or(x)
}

/// 缓存完整成功信封 `{code:0,message:"ok",data}`，键与 Python `@cached` 一致：
/// `{ns}/{func}:{md5(py_json(kwargs))[:12]}`。
///
/// `factory` 返回 `data` 部分；返回 `Err` 时不写缓存并透传错误。
pub async fn cached_ok<F, Fut>(
    state: &AppState,
    ns: &str,
    func: &str,
    kwargs: Value,
    ttl_secs: u64,
    factory: F,
) -> AppResult<Json<Value>>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = AppResult<Value>>,
{
    let env = state
        .cache
        .cached_result(ns, func, kwargs, ttl_secs, || async {
            let data = factory().await?;
            Ok(json!({"code": 0, "message": "ok", "data": data}))
        })
        .await?;
    Ok(Json(env))
}

use crate::error::AppError;

/// 拉取最近交易日分时（腾讯 `web.ifzq` 主源，东财 `push2delay` 兜底）。
///
/// 返回 `{"date": "YYYYMMDD", "pre_price": f64, "points": [{time, open, price,
/// high, low, volume, amount, avg}, ...]}`，字段与源 `fetcher.fetch_intraday_trend` 一致。
pub async fn fetch_intraday_trend(
    http: &reqwest::Client,
    code: &str,
) -> crate::error::AppResult<Value> {
    if crate::codes::is_bj_code(code) {
        return Err(AppError::bad_request(crate::codes::BJ_REJECT));
    }
    if let Some(v) = tx_intraday(http, code).await {
        return Ok(v);
    }
    if let Some(v) = em_intraday(http, code).await {
        return Ok(v);
    }
    Err(AppError::Other(format!(
        "分时数据为空: {code} (非交易日或接口无返回)"
    )))
}

async fn tx_intraday(http: &reqwest::Client, code: &str) -> Option<Value> {
    let prefix = if code.starts_with('6') {
        "sh"
    } else if code.starts_with('4') || code.starts_with('8') || code.starts_with("92") {
        "bj"
    } else {
        "sz"
    };
    let key = format!("{prefix}{code}");
    let url = "https://web.ifzq.gtimg.cn/appstock/app/minute/query";
    let v: Value = http
        .get(url)
        .query(&[("code", key.as_str())])
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let data = v.get("data")?.get(&key)?.get("data")?;
    let arr = data
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut points: Vec<Value> = Vec::new();
    for item in arr {
        let Some(s) = item.as_str() else { continue };
        let parts: Vec<&str> = s.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let Ok(open) = parts[1].parse::<f64>() else {
            continue;
        };
        let volume = parts[2].parse::<f64>().ok();
        let amount = parts.get(3).and_then(|x| x.parse::<f64>().ok());
        points.push(serde_json::json!({
            "time": parts[0],
            "open": open,
            "price": open,
            "high": null,
            "low": null,
            "volume": volume,
            "amount": amount,
            "avg": null,
        }));
    }
    if points.is_empty() {
        return None;
    }
    let date = data
        .get("date")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            points[0]
                .get("time")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    Some(serde_json::json!({
        "date": date,
        "pre_price": points[0].get("price").cloned().unwrap_or(Value::Null),
        "points": points,
    }))
}

async fn em_intraday(http: &reqwest::Client, code: &str) -> Option<Value> {
    let secid = format!("{}.{code}", if code.starts_with('6') { "1" } else { "0" });
    let url = "https://push2delay.eastmoney.com/api/qt/stock/trends2/get";
    let v: Value = http
        .get(url)
        .query(&[
            ("secid", secid),
            ("fields1", "f1,f2,f3,f7,f8".to_string()),
            ("fields2", "f51,f52,f53,f54,f55,f56,f57,f58".to_string()),
            ("klt", "1".to_string()),
            ("lmt", "500".to_string()),
            ("end", "20990101".to_string()),
            ("iscca", "1".to_string()),
        ])
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let data = v.get("data")?.clone();
    let trend = data
        .get("trend")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut points: Vec<Value> = Vec::new();
    for t in trend {
        // 源实现按对象取值；实际接口返回逗号分隔字符串，这里按字符串解析（见模块文档差异说明）
        let fields: Vec<String> = match &t {
            Value::String(s) => s.split(',').map(str::to_string).collect(),
            Value::Object(o) => ["f51", "f52", "f53", "f54", "f55", "f56", "f57", "f58"]
                .iter()
                .map(|k| match o.get(*k) {
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                    None => String::new(),
                })
                .collect(),
            _ => continue,
        };
        if fields.len() < 6 {
            continue;
        }
        let num = |i: usize| fields.get(i).and_then(|x| x.parse::<f64>().ok());
        let opt = |i: usize| num(i).map(Value::from).unwrap_or(Value::Null);
        points.push(serde_json::json!({
            "time": fields[0],
            "open": opt(1),
            "price": opt(2),
            "high": opt(3),
            "low": opt(4),
            "volume": opt(5),
            "amount": opt(6),
            "avg": opt(7),
        }));
    }
    if points.is_empty() {
        return None;
    }
    let date_str = points[0]
        .get("time")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(10)
        .collect::<String>()
        .replace('-', "");
    Some(serde_json::json!({
        "date": date_str,
        "pre_price": data.get("prePrice").cloned().unwrap_or(Value::Null),
        "points": points,
    }))
}
