//! 成交假设与交易成本（对齐 `app/strategy/execution.py`，回测 / 选股收益统计共用）。
use serde_json::{Map, Value};

use super::factors::{py_float_str, py_round, row_f64};

// 交易成本（%，单边费率）
pub const COST_COMMISSION: f64 = 0.025;
pub const COST_STAMP: f64 = 0.05;
pub const COST_TRANSFER: f64 = 0.001;
pub const COST_SLIPPAGE: f64 = 0.1;

pub const COST_BUY_PCT: f64 = COST_COMMISSION + COST_TRANSFER + COST_SLIPPAGE;
pub const COST_SELL_PCT: f64 = COST_COMMISSION + COST_STAMP + COST_TRANSFER + COST_SLIPPAGE;

fn raw_f64(row: &Map<String, Value>, key: &str) -> Option<f64> {
    row_f64(row, key)
}

/// 一字板：全日无波动（open == high == low，容差 1e-6）。
pub fn is_one_word(k: &Map<String, Value>) -> bool {
    let o = match raw_f64(k, "open") {
        Some(v) => v,
        None => return false,
    };
    let h = match raw_f64(k, "high") {
        Some(v) => v,
        None => return false,
    };
    let l = match raw_f64(k, "low") {
        Some(v) => v,
        None => return false,
    };
    (h - o).abs() < 1e-6 && (l - o).abs() < 1e-6
}

/// 封死涨停：一字板且顶在涨停价（容差 0.02 元）。
pub fn is_sealed_limit_up(
    k: &Map<String, Value>,
    entry: Option<f64>,
    limit_pct: Option<f64>,
) -> bool {
    is_sealed_limit_up_ref(k, entry, limit_pct, None)
}

/// 支持除权参考价 `ref_close` 的封板判定（基准价优先 ref_close）。
pub fn is_sealed_limit_up_ref(
    k: &Map<String, Value>,
    entry: Option<f64>,
    limit_pct: Option<f64>,
    ref_close: Option<f64>,
) -> bool {
    let lp = match limit_pct {
        Some(v) if v != 0.0 => v,
        _ => return false,
    };
    let base = ref_close.or(entry);
    let e = match base {
        Some(v) if v != 0.0 => v,
        _ => return false,
    };
    if !is_one_word(k) {
        return false;
    }
    let o = match raw_f64(k, "open") {
        Some(v) => v,
        None => return false,
    };
    let cap = e * (1.0 + lp / 100.0);
    o >= cap - 0.02
}

/// T+1 开盘即击穿止损线（跳空）。
pub fn is_gap_through_stop(k: &Map<String, Value>, entry: f64, stop_pct: f64) -> bool {
    let o = match raw_f64(k, "open") {
        Some(v) => v,
        None => return false,
    };
    if entry == 0.0 {
        return false;
    }
    o <= entry * (1.0 + stop_pct / 100.0)
}

/// 买入成交价；不可成交（封死涨停/开盘即涨停）返回 None。
pub fn buy_fill_price(k: &Map<String, Value>, entry: f64, limit_pct: Option<f64>) -> Option<f64> {
    buy_fill_price_ref(k, entry, limit_pct, None)
}

pub fn buy_fill_price_ref(
    k: &Map<String, Value>,
    entry: f64,
    limit_pct: Option<f64>,
    ref_close: Option<f64>,
) -> Option<f64> {
    if is_sealed_limit_up_ref(k, Some(entry), limit_pct, ref_close) {
        return None;
    }
    let o = raw_f64(k, "open")?;
    if entry == 0.0 {
        return None;
    }
    if let Some(lp) = limit_pct {
        let base = ref_close.filter(|v| *v != 0.0).unwrap_or(entry);
        if base > 0.0 {
            let cap = base * (1.0 + lp / 100.0);
            if o >= cap - 1e-6 {
                return None;
            }
        }
    }
    Some(o)
}

/// 卖出成交价与原因：一字板 > 跳空击穿止损 > 指定卖价。
pub fn sell_fill_price(
    k: &Map<String, Value>,
    entry: f64,
    exit_px: f64,
    stop_pct: Option<f64>,
) -> (f64, String) {
    if is_one_word(k) {
        return (exit_px, "一字板无法成交(按理论价记账)".to_string());
    }
    let o = raw_f64(k, "open");
    if let (Some(sp), Some(o)) = (stop_pct, o) {
        if entry != 0.0 && o <= entry * (1.0 + sp / 100.0) {
            return (
                py_round(o, 3),
                format!("跳空击穿止损(开盘价{})", py_float_str(o)),
            );
        }
    }
    (exit_px, String::new())
}

/// 成本后净收益率（%）。
pub fn net_pnl_pct(entry: Option<f64>, exit_px: Option<f64>) -> Option<f64> {
    let e = entry?;
    let x = exit_px?;
    if e == 0.0 || x == 0.0 {
        return None;
    }
    let gross = (x / e - 1.0) * 100.0;
    Some(py_round(gross - COST_BUY_PCT - COST_SELL_PCT, 3))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mk(o: f64, h: f64, l: f64) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("open".into(), json!(o));
        m.insert("high".into(), json!(h));
        m.insert("low".into(), json!(l));
        m
    }

    #[test]
    fn one_word_and_sealed() {
        assert!(is_one_word(&mk(10.0, 10.0, 10.0)));
        assert!(!is_one_word(&mk(10.0, 10.1, 10.0)));
        // 一字但未封涨停：11.0 涨停价，当前 10.0
        assert!(!is_sealed_limit_up(
            &mk(10.0, 10.0, 10.0),
            Some(10.0),
            Some(10.0)
        ));
        // 10.98 >= 11.0 - 0.02
        assert!(is_sealed_limit_up(
            &mk(10.98, 10.98, 10.98),
            Some(10.0),
            Some(10.0)
        ));
        assert!(!is_sealed_limit_up(
            &mk(10.97, 10.97, 10.97),
            Some(10.0),
            Some(10.0)
        ));
        assert!(!is_sealed_limit_up(&mk(11.0, 11.0, 11.0), Some(10.0), None));
        assert!(!is_sealed_limit_up(&mk(11.0, 11.0, 11.0), None, Some(10.0)));
    }

    #[test]
    fn fill_prices() {
        assert_eq!(
            buy_fill_price(&mk(10.0, 10.5, 9.8), 10.0, Some(10.0)),
            Some(10.0)
        );
        assert_eq!(
            buy_fill_price(&mk(11.0, 11.0, 11.0), 10.0, Some(10.0)),
            None
        );
        assert_eq!(
            buy_fill_price(&mk(11.0, 11.1, 10.9), 10.0, Some(10.0)),
            None
        );
        let (px, why) = sell_fill_price(&mk(10.0, 10.0, 10.0), 10.0, 9.0, Some(-5.0));
        assert_eq!(px, 9.0);
        assert!(why.contains("一字"));
        let (px, why) = sell_fill_price(&mk(9.0, 9.5, 8.9), 10.0, 9.5, Some(-5.0));
        assert_eq!(px, 9.0);
        assert!(why.starts_with("跳空击穿止损"));
        let (px, why) = sell_fill_price(&mk(9.6, 9.8, 9.5), 10.0, 9.5, Some(-5.0));
        assert_eq!(px, 9.5);
        assert_eq!(why, "");
        assert!(is_gap_through_stop(&mk(9.5, 9.6, 9.4), 10.0, -5.0));
        assert!(!is_gap_through_stop(&mk(9.6, 9.7, 9.5), 10.0, -5.0));
    }

    #[test]
    fn net_pnl() {
        let v = net_pnl_pct(Some(10.0), Some(11.0)).unwrap();
        // (10.0 - 0.302) = 9.698
        assert!((v - 9.698).abs() < 1e-9);
        assert_eq!(net_pnl_pct(Some(0.0), Some(11.0)), None);
        assert_eq!(net_pnl_pct(Some(10.0), None), None);
    }
}
