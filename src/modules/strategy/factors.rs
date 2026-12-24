//! 公共因子工具（对齐 `app/strategy/factors.py`）。
use serde_json::{Map, Value};

pub const CYCLE_MAIN: &str = "主升";
pub const CYCLE_FERMENT: &str = "发酵";
pub const CYCLE_CHOPPY: &str = "震荡";
pub const CYCLE_EBB: &str = "退潮";

/// 本项目可交易的沪深主板 + 创业板前缀（不含科创板）。
pub const TRADABLE_BOARD_PREFIX: [&str; 10] = [
    "600", "601", "603", "605", "000", "001", "002", "003", "300", "301",
];
/// 沪深 A 股全口径（含科创板 688/689）。
pub const A_SHARE_PREFIX: [&str; 12] = [
    "600", "601", "603", "605", "000", "001", "002", "003", "300", "301", "688", "689",
];

/// Python `str.startswith(tuple)`。
fn starts_with_any(s: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| s.starts_with(p))
}

/// Python `round(x, digits)` 的银行家舍入（Rust `format!` 同为就近取偶）。
pub fn py_round(x: f64, digits: i32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let d = digits.max(0) as usize;
    format!("{x:.d$}").parse::<f64>().unwrap_or(x)
}

/// Python `str(float)` 近似（用于错误/原因文案里的浮点插值）。
pub fn py_float_str(x: f64) -> String {
    if x.is_nan() {
        return "nan".to_string();
    }
    if x.is_infinite() {
        return if x.is_sign_positive() {
            "inf".to_string()
        } else {
            "-inf".to_string()
        };
    }
    let s = format!("{x}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.0")
    }
}

pub fn py_opt_float_str(x: Option<f64>) -> String {
    match x {
        Some(v) => py_float_str(v),
        None => "None".to_string(),
    }
}

/// Python 3.12+ 内置 `sum()` 对浮点序列的 Neumaier 补偿求和。
/// 与朴素累加在 1e-14 量级可能不同，而策略大量使用 `round(sum(x)/n, 2)`，
/// 在 .xx5 边界上会翻转最后一位，因此凡是 Python 对浮点列表求和的路径都用它。
pub fn py_sum_f64<I: IntoIterator<Item = f64>>(iter: I) -> f64 {
    let mut hi = 0.0_f64;
    let mut lo = 0.0_f64;
    for x in iter {
        if !x.is_finite() {
            return hi + x;
        }
        let t = hi + x;
        if hi.abs() >= x.abs() {
            lo += (hi - t) + x;
        } else {
            lo += (x - t) + hi;
        }
        hi = t;
    }
    hi + lo
}

/// 读取行内浮点（Python dict 数值 / None）。
pub fn row_f64(row: &Map<String, Value>, key: &str) -> Option<f64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// 读取行内整数（兼容 SQLite 返回的整数/浮点）。
pub fn row_i64(row: &Map<String, Value>, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Some(Value::Bool(b)) => Some(if *b { 1 } else { 0 }),
        _ => None,
    }
}

/// 读取行内字符串（None / NULL → None）。
pub fn row_str(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(|s| s.to_string())
}

/// 读取行内字符串，None → `""`（对齐 `x.get(k) or ""` 的常见写法）。
pub fn row_text(row: &Map<String, Value>, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Python 真值：数值非零。
pub fn truthy_f64(v: f64) -> bool {
    v != 0.0
}

pub fn next_business_day(dates: &[String], d: &str) -> Option<String> {
    dates.iter().find(|x| x.as_str() > d).cloned()
}

pub fn prev_business_day(dates: &[String], d: &str) -> Option<String> {
    dates.iter().rev().find(|x| x.as_str() < d).cloned()
}

pub fn is_st(name: Option<&str>) -> bool {
    let n = name.unwrap_or("").to_uppercase();
    n.contains("ST") || n.contains("*ST")
}

pub fn is_tradable_board(code: &str) -> bool {
    starts_with_any(code, &TRADABLE_BOARD_PREFIX)
}

pub fn is_a_share(code: &str) -> bool {
    starts_with_any(code, &A_SHARE_PREFIX)
}

/// 涨跌停幅度（%）：300/301/688/689 → 20%，其余 10%；`name` 不参与判定。
pub fn limit_pct(code: &str, _name: &str) -> f64 {
    let c = code.trim();
    if c.starts_with("300") || c.starts_with("301") || c.starts_with("688") || c.starts_with("689")
    {
        20.0
    } else {
        10.0
    }
}

pub fn is_low_float(float_mv: Option<f64>) -> bool {
    match float_mv {
        None => false,
        Some(v) => v < 50e8,
    }
}

/// 给定现价与前收，计算涨跌幅%。
pub fn margin_pct(price: Option<f64>, prev_close: Option<f64>) -> Option<f64> {
    let p = price?;
    let pc = prev_close?;
    if p == 0.0 || pc == 0.0 {
        return None;
    }
    Some(py_round((p / pc - 1.0) * 100.0, 2))
}

/// 解析 '3/3' -> (3,3)。
pub fn parse_up_count(up_count: Option<&str>) -> Option<(i64, i64)> {
    let s = up_count?;
    if s.is_empty() || !s.contains('/') {
        return None;
    }
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() != 2 {
        return None;
    }
    let a = parts[0].trim().parse::<i64>().ok()?;
    let b = parts[1].trim().parse::<i64>().ok()?;
    Some((a, b))
}

/// 封板时间 '093000' -> 距 09:25 的秒数。
pub fn seal_time_seconds(ts: Option<&str>) -> Option<i64> {
    let ts = ts?;
    if ts.len() < 6 || !ts.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !ts.is_ascii() {
        return None;
    }
    let hh = ts[0..2].parse::<i64>().ok()?;
    let mm = ts[2..4].parse::<i64>().ok()?;
    let ss = ts[4..6].parse::<i64>().ok()?;
    let total_open = 9 * 3600 + 25 * 60;
    let secs = hh * 3600 + mm * 60 + ss;
    Some((secs - total_open).max(0))
}

/// 成交额在全候选池中的排名（1-based）。
pub fn amount_rank_of(amount: Option<f64>, items: &[Map<String, Value>]) -> i64 {
    let Some(amount) = amount else {
        return items.len() as i64 + 1;
    };
    let mut sorted_amt: Vec<f64> = items
        .iter()
        .map(|x| row_f64(x, "amount").unwrap_or(0.0))
        .collect();
    sorted_amt.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let rank = sorted_amt.iter().filter(|a| **a > amount).count() as i64 + 1;
    rank
}

/// 量能对比：当日换手 / 前期均换手。
pub fn volume_ratio(turnover_ratio: Option<f64>, avg_turnover: Option<f64>) -> Option<f64> {
    let t = turnover_ratio?;
    let a = avg_turnover?;
    if t == 0.0 || a == 0.0 || a <= 0.0 {
        return None;
    }
    Some(py_round(t / a, 2))
}

/// Python `json.dumps(str)`（ensure_ascii=False）。
pub fn py_json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// Python `json.dumps(v, ensure_ascii=False)` 默认分隔符（`", "` / `": "`）。
pub fn py_json_dumps(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::String(s) => py_json_str(s),
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().map(py_json_dumps).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(o) => {
            let parts: Vec<String> = o
                .iter()
                .map(|(k, v)| format!("{}: {}", py_json_str(k), py_json_dumps(v)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

/// `pack_meta(**kw)`：保持传入顺序，丢弃 None（JSON null），Python json.dumps 格式。
pub fn pack_meta(pairs: &[(&str, Value)]) -> String {
    let parts: Vec<String> = pairs
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| format!("{}: {}", py_json_str(k), py_json_dumps(v)))
        .collect();
    format!("{{{}}}", parts.join(", "))
}

/// 有序对象的 Python json.dumps。
pub fn py_json_dumps_pairs(pairs: &[(&str, Value)]) -> String {
    let parts: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{}: {}", py_json_str(k), py_json_dumps(v)))
        .collect();
    format!("{{{}}}", parts.join(", "))
}

/// 情绪周期定位：退潮优先，其次主升/发酵，其余震荡。
pub fn classify_cycle(
    zt: i64,
    dn: i64,
    seal_rate: f64,
    max_height: i64,
    amount_chg: Option<f64>,
) -> &'static str {
    if dn >= 12 || seal_rate < 55.0 || zt < 25 || amount_chg.map(|a| a <= -2000.0).unwrap_or(false)
    {
        return CYCLE_EBB;
    }
    if zt >= 45 && seal_rate >= 65.0 && dn <= 6 && max_height >= 4 {
        return CYCLE_MAIN;
    }
    if zt >= 35 && seal_rate >= 60.0 && dn <= 12 {
        return CYCLE_FERMENT;
    }
    CYCLE_CHOPPY
}

/// 当前时间 ISO 秒级（北京时间）。
pub fn now() -> String {
    crate::time::now_iso_secs()
}

/// Python 切片 `seq[:n]` 的长度语义（支持负数）。
pub fn py_slice_len(len: usize, n: i64) -> usize {
    if n >= 0 {
        (n as usize).min(len)
    } else {
        ((len as i64) + n).max(0) as usize
    }
}

// ---------------------------------------------------------------- params 转换
/// Python `float(v)`。
pub fn py_to_f64(v: &Value) -> Result<f64, String> {
    match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| "参数不是有效数字".to_string()),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("could not convert string to float: '{s}'")),
        Value::Null => {
            Err("float() argument must be a string or a real number, not 'NoneType'".to_string())
        }
        other => Err(format!(
            "float() argument must be a string or a real number, not '{}'",
            other
        )),
    }
}

/// Python `int(v)`。
pub fn py_to_i64(v: &Value) -> Result<i64, String> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64() {
                Ok(f.trunc() as i64)
            } else {
                Err("参数不是有效整数".to_string())
            }
        }
        Value::Bool(b) => Ok(if *b { 1 } else { 0 }),
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("invalid literal for int() with base 10: '{s}'")),
        Value::Null => Err(
            "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'"
                .to_string(),
        ),
        other => Err(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            other
        )),
    }
}

/// Python `bool(v)`。
pub fn py_truthy_value(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `float(p.get(key, default))`。
pub fn param_f64(p: &Map<String, Value>, key: &str, default: f64) -> Result<f64, String> {
    match p.get(key) {
        Some(v) => py_to_f64(v),
        None => Ok(default),
    }
}

/// `int(p.get(key, default))`。
pub fn param_i64(p: &Map<String, Value>, key: &str, default: i64) -> Result<i64, String> {
    match p.get(key) {
        Some(v) => py_to_i64(v),
        None => Ok(default),
    }
}

/// `bool(p.get(key, default))`。
pub fn param_bool(p: &Map<String, Value>, key: &str, default: bool) -> bool {
    match p.get(key) {
        Some(v) => py_truthy_value(Some(v)),
        None => default,
    }
}

/// `p.get(key, default)` 后按 `float` 转换，显式 null 保持 None。
pub fn param_opt_f64(
    p: &Map<String, Value>,
    key: &str,
    default: f64,
) -> Result<Option<f64>, String> {
    match p.get(key) {
        None => Ok(Some(default)),
        Some(Value::Null) => Ok(None),
        Some(v) => py_to_f64(v).map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_matches_source() {
        assert_eq!(classify_cycle(30, 3, 70.0, 3, None), CYCLE_CHOPPY);
        assert_eq!(classify_cycle(50, 2, 70.0, 5, None), CYCLE_MAIN);
        assert_eq!(classify_cycle(36, 5, 61.0, 2, None), CYCLE_FERMENT);
        assert_eq!(classify_cycle(20, 0, 80.0, 2, None), CYCLE_EBB);
        assert_eq!(classify_cycle(40, 3, 70.0, 3, Some(-2500.0)), CYCLE_EBB);
        assert_eq!(classify_cycle(40, 3, 70.0, 3, Some(-2000.0)), CYCLE_EBB);
        assert_eq!(classify_cycle(30, 3, 70.0, 3, Some(-1999.9)), CYCLE_CHOPPY);
    }

    #[test]
    fn boards_and_limit_pct() {
        assert!(is_tradable_board("600000"));
        assert!(is_tradable_board("300750"));
        assert!(!is_tradable_board("688001"));
        assert!(is_a_share("688001"));
        assert!(!is_a_share("920001"));
        assert_eq!(limit_pct("300750", ""), 20.0);
        assert_eq!(limit_pct("688001", ""), 20.0);
        assert_eq!(limit_pct("600000", "*ST九鼎"), 10.0);
        assert_eq!(limit_pct("", ""), 10.0);
    }

    #[test]
    fn parse_helpers() {
        assert_eq!(parse_up_count(Some("3/3")), Some((3, 3)));
        assert_eq!(parse_up_count(Some("3/3/3")), None);
        assert_eq!(parse_up_count(Some("")), None);
        assert_eq!(parse_up_count(None), None);
        assert_eq!(seal_time_seconds(Some("093000")), Some(300));
        assert_eq!(seal_time_seconds(Some("092000")), Some(0));
        assert_eq!(seal_time_seconds(Some("0925")), None);
        assert_eq!(seal_time_seconds(Some("09:30:00")), None);
        assert_eq!(seal_time_seconds(None), None);
    }

    #[test]
    fn py_round_matches_python() {
        assert_eq!(py_round(2.675, 2), 2.67);
        assert_eq!(py_round(0.125, 2), 0.12);
        assert_eq!(py_round(-1.5, 0), -2.0);
        assert_eq!(py_round(12.345, 3), 12.345);
    }

    #[test]
    fn pack_meta_uses_python_json_separators_and_drops_none() {
        let s = pack_meta(&[
            ("flags", serde_json::json!(["a", "b"])),
            ("confirm", Value::from("x")),
            ("none", Value::Null),
            ("n", serde_json::json!(1)),
            ("f", serde_json::json!(1.5)),
            ("b", serde_json::json!(true)),
        ]);
        assert_eq!(
            s,
            r#"{"flags": ["a", "b"], "confirm": "x", "n": 1, "f": 1.5, "b": true}"#
        );
    }

    #[test]
    fn margin_and_volume_edges() {
        assert_eq!(margin_pct(Some(10.0), Some(8.0)), Some(25.0));
        assert_eq!(margin_pct(Some(0.0), Some(8.0)), None);
        assert_eq!(margin_pct(Some(10.0), Some(0.0)), None);
        assert_eq!(volume_ratio(Some(10.0), Some(5.0)), Some(2.0));
        assert_eq!(volume_ratio(Some(0.0), Some(5.0)), None);
        assert_eq!(volume_ratio(Some(10.0), Some(-1.0)), None);
        assert!(!is_low_float(Some(50e8)));
        assert!(is_low_float(Some(49.9e8)));
        assert!(!is_low_float(None));
    }

    #[test]
    fn py_slice_matches_python() {
        assert_eq!(py_slice_len(5, 2), 2);
        assert_eq!(py_slice_len(5, 10), 5);
        assert_eq!(py_slice_len(5, -1), 4);
        assert_eq!(py_slice_len(5, -10), 0);
    }

    #[test]
    fn param_conversions_match_python() {
        assert_eq!(py_to_f64(&serde_json::json!(" 1.5 ")), Ok(1.5));
        assert_eq!(py_to_f64(&serde_json::json!(true)), Ok(1.0));
        assert!(py_to_f64(&Value::Null).is_err());
        assert_eq!(py_to_i64(&serde_json::json!(60.9)), Ok(60));
        assert_eq!(py_to_i64(&serde_json::json!("60")), Ok(60));
        assert!(py_to_i64(&serde_json::json!("60.0")).is_err());
        assert!(py_truthy_value(Some(&serde_json::json!("x"))));
        assert!(!py_truthy_value(Some(&serde_json::json!(""))));
        assert!(!py_truthy_value(Some(&Value::Null)));
        assert!(py_truthy_value(Some(&serde_json::json!([1]))));
        let p: Map<String, Value> = serde_json::from_str(r#"{"a": 1, "b": null}"#).unwrap();
        assert_eq!(param_f64(&p, "a", 2.0), Ok(1.0));
        assert_eq!(param_f64(&p, "missing", 2.0), Ok(2.0));
        assert!(param_f64(&p, "b", 2.0).is_err());
        assert!(!param_bool(&p, "b", true));
        assert!(param_bool(&p, "missing", true));
        assert_eq!(param_opt_f64(&p, "b", 2.0), Ok(None));
        assert_eq!(param_opt_f64(&p, "missing", 2.0), Ok(Some(2.0)));
    }
}
