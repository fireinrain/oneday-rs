//! 复权口径纯计算（对齐原 `app/data/adjust.py`）。
//!
//! - `daily_kline` / `nt_market_data` 存不复权真实成交价；
//! - `adj_factor` 存累计后复权因子 `F(date)`；
//!   `hfq = raw * F(date)`，`qfq = raw * F(date) / F(anchor)`。
use serde_json::Value;

pub const ADJUST_MODES: [&str; 3] = ["none", "qfq", "hfq"];
pub const PRICE_FIELDS: [&str; 4] = ["open", "high", "low", "close"];

/// 对齐 Python `normalize_adjust(mode, default=...)`。
pub fn normalize_adjust(mode: Option<&str>, default: &str) -> Result<String, String> {
    let raw = mode.unwrap_or(default);
    let m = raw.trim().to_lowercase();
    match m.as_str() {
        "" | "none" | "raw" | "unadjusted" | "bfq" => Ok("none".into()),
        "qfq" | "pre" | "forward" => Ok("qfq".into()),
        "hfq" | "post" | "back" | "backward" => Ok("hfq".into()),
        _ => Err(format!(
            "不支持的复权方式: {}（可选 none/qfq/hfq）",
            py_repr(mode.unwrap_or(raw))
        )),
    }
}

fn py_repr(s: &str) -> String {
    let has_single = s.contains('\'');
    let has_double = s.contains('"');
    if has_single && !has_double {
        format!("\"{s}\"")
    } else {
        let escaped = s.replace('\\', "\\\\").replace('\'', "\\'");
        format!("'{escaped}'")
    }
}

/// 交易所四舍五入到分（对齐 `floor(v*100 + 0.5 + 1e-9) / 100`）。
pub fn round_price(value: Option<f64>) -> Option<f64> {
    let v = value?;
    if !v.is_finite() {
        return None;
    }
    Some(((v * 100.0 + 0.5 + 1e-9).floor()) / 100.0)
}

pub fn round_price_f64(v: f64) -> Option<f64> {
    if !v.is_finite() {
        return None;
    }
    Some(((v * 100.0 + 0.5 + 1e-9).floor()) / 100.0)
}

#[derive(Debug, Clone, Default)]
pub struct FactorSeries {
    dates: Vec<String>,
    factors: Vec<f64>,
}

impl FactorSeries {
    pub fn new(events: &[(String, f64)]) -> Self {
        let mut map = std::collections::BTreeMap::<String, f64>::new();
        for (d, f) in events {
            let ds = d.replace('-', " ");
            let ds = ds.trim().replace(' ', "");
            if ds.len() != 8 || !ds.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if !f.is_finite() || *f <= 0.0 {
                continue;
            }
            map.insert(ds, *f);
        }
        // 对齐 Python `normalize_factor_events`：按日期升序后做前缀最大值归一化，
        // 保证累计后复权因子单调非减（过滤上游偶发噪声导致的回落）。
        let mut running = 0.0_f64;
        let mut factors = Vec::with_capacity(map.len());
        for f in map.values().copied() {
            if f < running {
                factors.push(running);
            } else {
                running = f;
                factors.push(f);
            }
        }
        Self {
            dates: map.keys().cloned().collect(),
            factors,
        }
    }

    pub fn from_rows(rows: &[(String, f64)]) -> Self {
        Self::new(rows)
    }

    pub fn is_empty(&self) -> bool {
        self.dates.is_empty()
    }

    pub fn len(&self) -> usize {
        self.dates.len()
    }

    pub fn events(&self) -> Vec<(String, f64)> {
        self.dates
            .iter()
            .cloned()
            .zip(self.factors.iter().copied())
            .collect()
    }

    pub fn latest(&self) -> f64 {
        self.factors.last().copied().unwrap_or(1.0)
    }

    pub fn latest_date(&self) -> &str {
        self.dates.last().map(String::as_str).unwrap_or("")
    }

    /// 对齐 Python `bisect_right(_dates, ds)`：日期不 strip，仅移除 `-`。
    pub fn at(&self, date: &str) -> f64 {
        if self.dates.is_empty() || date.is_empty() {
            return 1.0;
        }
        let ds = date.replace('-', "");
        let i = self.dates.partition_point(|d| d.as_str() <= ds.as_str());
        if i == 0 {
            1.0
        } else {
            self.factors[i - 1]
        }
    }
}

pub fn adjust_price(
    raw: Option<f64>,
    factor: f64,
    adjust: &str,
    anchor_factor: f64,
) -> Option<f64> {
    let raw = raw?;
    match adjust {
        "none" => Some(raw),
        "hfq" => Some(raw * factor),
        "qfq" => {
            let anchor = if anchor_factor != 0.0 {
                anchor_factor
            } else {
                1.0
            };
            Some(raw * factor / anchor)
        }
        _ => None,
    }
}

pub fn reference_prev_close(
    prev_raw_close: Option<f64>,
    prev_date: &str,
    cur_date: &str,
    series: &FactorSeries,
) -> Option<f64> {
    let prev = prev_raw_close?;
    let f_prev = if prev_date.is_empty() {
        1.0
    } else {
        series.at(prev_date)
    };
    let f_cur = if cur_date.is_empty() {
        1.0
    } else {
        series.at(cur_date)
    };
    if f_cur == 0.0 {
        return round_price(Some(prev));
    }
    round_price(Some(prev * f_prev / f_cur))
}

/// Python 内置 `round(x, 2)`（ties-to-even）。
pub fn pct_vs_ref(raw_close: Option<f64>, ref_close: Option<f64>) -> Option<f64> {
    let raw = raw_close?;
    let rf = ref_close?;
    if !raw.is_finite() || !rf.is_finite() || rf <= 0.0 {
        return None;
    }
    Some(crate::modules::common::py_round(
        (raw / rf - 1.0) * 100.0,
        2,
    ))
}

pub fn val_f64(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_aliases() {
        assert_eq!(normalize_adjust(Some("raw"), "none").unwrap(), "none");
        assert_eq!(normalize_adjust(Some("pre"), "none").unwrap(), "qfq");
        assert_eq!(normalize_adjust(Some("QFQ"), "none").unwrap(), "qfq");
        assert_eq!(normalize_adjust(Some(""), "qfq").unwrap(), "none");
        assert_eq!(normalize_adjust(None, "qfq").unwrap(), "qfq");
        let e = normalize_adjust(Some("bad"), "none").unwrap_err();
        assert_eq!(e, "不支持的复权方式: 'bad'（可选 none/qfq/hfq）");
    }

    #[test]
    fn factor_series_bisect() {
        let s = FactorSeries::new(&[
            ("20250103".into(), 2.0),
            ("20240601".into(), 1.5),
            ("20250103".into(), 2.0),
        ]);
        assert_eq!(s.at("20240101"), 1.0);
        assert_eq!(s.at("20240601"), 1.5);
        assert_eq!(s.at("20241231"), 1.5);
        assert_eq!(s.at("20250103"), 2.0);
        assert_eq!(s.at("20260101"), 2.0);
        assert_eq!(s.latest(), 2.0);
    }

    #[test]
    fn factor_series_is_monotonic_non_decreasing() {
        let s = FactorSeries::new(&[
            ("20250103".into(), 2.0),
            ("20250104".into(), 1.5),
            ("20250105".into(), 2.2),
            ("bad".into(), 9.0),
            ("20250106".into(), 0.0),
        ]);
        assert_eq!(s.at("20250103"), 2.0);
        assert_eq!(s.at("20250104"), 2.0);
        assert_eq!(s.at("20250105"), 2.2);
        assert_eq!(s.at("20250106"), 2.2);
    }

    #[test]
    fn round_and_ref() {
        assert_eq!(round_price(Some(1.005)), Some(1.01));
        let s = FactorSeries::new(&[("20250103".into(), 2.0)]);
        assert_eq!(
            reference_prev_close(Some(10.0), "20250102", "20250103", &s),
            Some(5.0)
        );
        assert_eq!(pct_vs_ref(Some(5.2), Some(5.0)), Some(4.0));
    }
}
