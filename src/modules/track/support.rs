//! 支撑位计算、斐波那契时间窗口、量价分析工具（对齐 `app/track/support.py`）。

pub const FIB_WINDOWS: [i64; 4] = [3, 5, 8, 13];
pub const DEGENERATE_SPREAD: f64 = 0.005;

/// 涨停当日的四档支撑阶梯；一字板阶梯坍缩时用前一日结构补足下档。
pub fn compute_supports(
    zt_close: f64,
    zt_open: f64,
    zt_low: f64,
    prev_close: Option<f64>,
    prev_low: Option<f64>,
) -> (f64, f64, f64, f64) {
    let spread = if zt_close > 0.0 {
        (zt_close - zt_low).abs() / zt_close
    } else {
        0.0
    };
    if spread >= DEGENERATE_SPREAD {
        return (
            py_round(zt_close, 3),
            py_round((zt_open + zt_close) / 2.0, 3),
            py_round(zt_open, 3),
            py_round(zt_low, 3),
        );
    }
    let base_open = prev_close
        .filter(|v| *v > 0.0 && *v < zt_close)
        .unwrap_or(zt_close * 0.97);
    let base_low = prev_low
        .filter(|v| *v > 0.0 && *v < base_open)
        .unwrap_or(base_open * 0.97);
    (
        py_round(zt_close, 3),
        py_round((zt_close + base_open) / 2.0, 3),
        py_round(base_open, 3),
        py_round(base_low, 3),
    )
}

/// 与 Python `round(float, digits)` 对齐（精确十进制 ties-to-even）。
pub fn py_round(x: f64, digits: i32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let d = digits.max(0) as usize;
    format!("{x:.d$}").parse::<f64>().unwrap_or(x)
}

pub fn nearest_support(
    close: f64,
    support_close: f64,
    support_half: f64,
    support_open: f64,
    support_low: f64,
) -> &'static str {
    if close >= support_close {
        "close"
    } else if close >= support_half {
        "half"
    } else if close >= support_open {
        "open"
    } else if close >= support_low {
        "low"
    } else {
        "broken"
    }
}

pub fn is_fib_day(day_index: i64) -> bool {
    FIB_WINDOWS.contains(&day_index)
}

pub fn lower_shadow_ratio(open_: f64, close: f64, high: f64, low: f64) -> f64 {
    let rng = high - low;
    if rng <= 0.0 {
        return 0.0;
    }
    py_round((open_.min(close) - low) / rng, 3)
}

pub fn is_doji(open_: f64, close: f64, high: f64, low: f64) -> bool {
    let rng = high - low;
    if rng <= 0.0 {
        return false;
    }
    (close - open_).abs() / rng <= 0.1
}

pub fn is_staple(close: f64, prev_close: Option<f64>, open_: f64, high: f64, low: f64) -> bool {
    if lower_shadow_ratio(open_, close, high, low) >= 0.3 {
        return true;
    }
    if is_doji(open_, close, high, low) {
        return true;
    }
    if let Some(pc) = prev_close.filter(|x| *x > 0.0 && close < *x) {
        let chg = (close / pc - 1.0) * 100.0;
        if chg >= -1.0 {
            return true;
        }
    }
    false
}

pub fn compute_ma(closes: &[f64], period: usize) -> Vec<Option<f64>> {
    closes
        .iter()
        .enumerate()
        .map(|(i, _)| {
            if i + 1 < period {
                None
            } else {
                Some(py_round(
                    closes[i + 1 - period..=i].iter().sum::<f64>() / period as f64,
                    3,
                ))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degenerate_one_word_board_uses_prev_day() {
        let (c, h, o, l) = compute_supports(10.0, 10.0, 10.0, Some(9.1), Some(9.0));
        assert_eq!((c, h, o, l), (10.0, 9.55, 9.1, 9.0));
        assert_eq!(nearest_support(9.6, c, h, o, l), "half");
        assert_eq!(nearest_support(9.5, c, h, o, l), "open");
        assert_eq!(nearest_support(8.9, c, h, o, l), "broken");
    }

    #[test]
    fn ma_and_fib() {
        assert_eq!(compute_ma(&[1.0, 2.0, 3.0], 3), vec![None, None, Some(2.0)]);
        assert!(is_fib_day(8));
        assert!(!is_fib_day(7));
    }
}
