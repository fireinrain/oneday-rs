//! 腾讯批量行情（对齐 `app/data/rank_fetcher.py` 的 `_tx_symbol/_tx_raw/_tx_num`）。
use std::collections::HashMap;

use serde_json::{Map, Value};

/// 6 位代码 → 腾讯带市场前缀：6/9/11 → sh，0/3/12 → sz，4/8 → bj。
/// 已带 `sh/sz/bj` 前缀的 8 位代码原样返回（指数要用）。
pub fn tx_symbol(code: &str) -> String {
    let c = code.trim();
    if crate::codes::is_bj_code(c) {
        return String::new();
    }
    let lower = c.to_ascii_lowercase();
    if c.len() == 8 && matches!(&lower[..2], "sh" | "sz" | "bj") {
        return lower;
    }
    if c.starts_with('6') || c.starts_with('9') || c.starts_with("11") {
        return format!("sh{c}");
    }
    if c.starts_with('0') || c.starts_with('3') || c.starts_with("12") {
        return format!("sz{c}");
    }
    if c.starts_with('4') || c.starts_with('8') {
        return format!("bj{c}");
    }
    format!("sh{c}")
}

/// 取腾讯字段并转 float；缺失/异常返回 None（`-` 与空串都很常见）。
pub fn tx_num(f: &[String], idx: usize, scale: f64) -> Option<f64> {
    let v = f.get(idx)?;
    if v.is_empty() || v == "-" {
        return None;
    }
    v.parse::<f64>().ok().map(|x| x * scale)
}

/// 腾讯批量行情原始字段：`{code: fields}`（按 `~` 切分）。
///
/// 字段下标（实测）：[1]名称 [2]代码 [3]现价 [4]昨收 [5]今开 [30]时间戳
/// [31]涨跌额 [32]涨跌幅 [33]最高 [34]最低 [37]成交额(万元) [38]换手%
/// [44]流通市值(亿) [45]总市值(亿)。
pub async fn tx_raw(http: &reqwest::Client, codes: &[String]) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    if codes.is_empty() {
        return out;
    }
    let symbols = codes
        .iter()
        .filter(|c| !c.trim().is_empty() && !crate::codes::is_bj_code(c))
        .map(|c| tx_symbol(c))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    if symbols.is_empty() {
        return out;
    }
    let url = format!("https://qt.gtimg.cn/q={symbols}");
    let text = match http.get(&url).send().await {
        Ok(resp) => match resp.text().await {
            Ok(t) => t,
            Err(_) => return out,
        },
        Err(_) => return out,
    };
    for line in text.split(';') {
        let Some((_, rest)) = line.split_once("=\"") else {
            continue;
        };
        let f: Vec<String> = rest
            .trim_end_matches(['"', ';'])
            .split('~')
            .map(str::to_string)
            .collect();
        if f.len() < 33 {
            continue;
        }
        out.insert(f[2].clone(), f);
    }
    out
}

fn opt_val(v: Option<f64>) -> Value {
    v.map(Value::from).unwrap_or(Value::Null)
}

/// 腾讯批量实时行情：`{code: {name, price, pct, change, yc, open, high, low, time}}`。
pub async fn fetch_quotes(http: &reqwest::Client, codes: &[String]) -> Map<String, Value> {
    let mut out = Map::new();
    for (code, f) in tx_raw(http, codes).await {
        if crate::codes::is_bj_code(&code) {
            continue;
        }
        if f.len() < 35 {
            continue;
        }
        let price = tx_num(&f, 3, 1.0);
        let pct = tx_num(&f, 32, 1.0);
        let (Some(price), Some(pct)) = (price, pct) else {
            continue;
        };
        let mut q = Map::new();
        q.insert(
            "name".into(),
            Value::from(f.get(1).cloned().unwrap_or_default()),
        );
        q.insert("price".into(), Value::from(price));
        q.insert("pct".into(), Value::from(pct));
        q.insert("change".into(), opt_val(tx_num(&f, 31, 1.0)));
        q.insert("yc".into(), opt_val(tx_num(&f, 4, 1.0)));
        q.insert("open".into(), opt_val(tx_num(&f, 5, 1.0)));
        q.insert("high".into(), opt_val(tx_num(&f, 33, 1.0)));
        q.insert("low".into(), opt_val(tx_num(&f, 34, 1.0)));
        q.insert(
            "time".into(),
            Value::from(f.get(30).cloned().unwrap_or_default()),
        );
        out.insert(code, Value::Object(q));
    }
    out
}

/// 腾讯批量行情 + 成交额/换手/市值（单位统一为「元」）。
pub async fn fetch_quotes_full(http: &reqwest::Client, codes: &[String]) -> Map<String, Value> {
    let mut out = Map::new();
    for (code, f) in tx_raw(http, codes).await {
        if crate::codes::is_bj_code(&code) {
            continue;
        }
        let price = tx_num(&f, 3, 1.0);
        let pct = tx_num(&f, 32, 1.0);
        if price.is_none() && pct.is_none() {
            continue;
        }
        let name = f.get(1).cloned().unwrap_or_default();
        let mut q = Map::new();
        q.insert(
            "name".into(),
            if name.is_empty() {
                Value::Null
            } else {
                Value::from(name)
            },
        );
        q.insert("price".into(), opt_val(price));
        q.insert("pct".into(), opt_val(pct));
        q.insert("change".into(), opt_val(tx_num(&f, 31, 1.0)));
        q.insert("yc".into(), opt_val(tx_num(&f, 4, 1.0)));
        q.insert("open".into(), opt_val(tx_num(&f, 5, 1.0)));
        q.insert("high".into(), opt_val(tx_num(&f, 33, 1.0)));
        q.insert("low".into(), opt_val(tx_num(&f, 34, 1.0)));
        q.insert(
            "time".into(),
            Value::from(if f.len() > 30 {
                f[30].clone()
            } else {
                String::new()
            }),
        );
        q.insert("amount".into(), opt_val(tx_num(&f, 37, 10000.0)));
        q.insert("turnover".into(), opt_val(tx_num(&f, 38, 1.0)));
        q.insert("float_mv".into(), opt_val(tx_num(&f, 44, 1e8)));
        q.insert("total_mv".into(), opt_val(tx_num(&f, 45, 1e8)));
        out.insert(code, Value::Object(q));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_follow_market_rules() {
        assert_eq!(tx_symbol("600000"), "sh600000");
        assert_eq!(tx_symbol("000001"), "sz000001");
        assert_eq!(tx_symbol("300750"), "sz300750");
        assert_eq!(tx_symbol("830799"), "");
        assert_eq!(tx_symbol("920001"), "");
        assert_eq!(tx_symbol("4"), "");
        assert_eq!(tx_symbol("110043"), "sh110043");
        assert_eq!(tx_symbol("123001"), "sz123001");
        assert_eq!(tx_symbol("sh000001"), "sh000001");
        assert_eq!(tx_symbol("SZ399106"), "sz399106");
    }

    #[test]
    fn numbers_tolerate_placeholders() {
        let f: Vec<String> = ["", "-", "12.5", "abc"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(tx_num(&f, 0, 1.0), None);
        assert_eq!(tx_num(&f, 1, 1.0), None);
        assert_eq!(tx_num(&f, 2, 2.0), Some(25.0));
        assert_eq!(tx_num(&f, 3, 1.0), None);
        assert_eq!(tx_num(&f, 9, 1.0), None);
    }
}
