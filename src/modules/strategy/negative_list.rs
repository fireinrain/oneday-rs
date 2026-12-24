//! 负面清单一票否决过滤器（对齐 `app/strategy/negative_list.py`）。
use std::collections::BTreeSet;

use super::factors::is_st;

/// 返回 (是否被否决, 否决/警示标记集合)。
#[allow(clippy::too_many_arguments)]
pub fn negative_check(
    _code: &str,
    name: Option<&str>,
    is_zt: bool,
    break_count: Option<i64>,
    turnover: Option<f64>,
    _float_mv: Option<f64>,
    amount: Option<f64>,
    consecutive: Option<i64>,
    first_seal: Option<&str>,
    is_break_pool: bool,
) -> (bool, BTreeSet<String>) {
    let mut rejects: BTreeSet<String> = BTreeSet::new();

    if is_st(name) {
        rejects.insert("ST股/退市风险".to_string());
    }

    if let Some(a) = amount {
        if a < 50_000_000.0 {
            rejects.insert("流动性匮乏(成交额<5000万)".to_string());
        }
    }

    // 一字独食：涨停且首次封板时间极早(开盘即封)且换手极低 且连板>=2
    if is_zt && consecutive.map(|c| c != 0).unwrap_or(false) && consecutive.unwrap_or(0) >= 2 {
        if let (Some(t), Some(fs)) = (turnover, first_seal) {
            if t < 0.02 && !fs.is_empty() && fs.starts_with("09") {
                rejects.insert("疑似一字独食(开盘一字+极低换手)".to_string());
            }
        }
    }

    if consecutive.map(|c| c != 0 && c >= 6).unwrap_or(false) {
        rejects.insert("连板高度>=6透支风险".to_string());
    }

    let mut warns: BTreeSet<String> = BTreeSet::new();
    if is_break_pool && !is_zt {
        if break_count.unwrap_or(0) >= 2 {
            warns.insert("炸板未回封(警惕)".to_string());
        } else {
            warns.insert("高位炸板需次日验证".to_string());
        }
    }
    if let Some(t) = turnover {
        if t > 25.0 && !is_zt {
            warns.insert("超爆量分歧(>25%)".to_string());
        }
    }

    let mut all_flags = rejects.clone();
    all_flags.extend(warns);
    (!rejects.is_empty(), all_flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_st_and_low_liquidity() {
        let (rej, flags) = negative_check(
            "600000",
            Some("*ST测试"),
            true,
            Some(0),
            Some(5.0),
            None,
            Some(10_000_000.0),
            Some(1),
            Some("093000"),
            false,
        );
        assert!(rej);
        assert!(flags.contains("ST股/退市风险"));
        assert!(flags.contains("流动性匮乏(成交额<5000万)"));
    }

    #[test]
    fn warns_break_pool_and_hot_turnover() {
        let (rej, flags) = negative_check(
            "600000",
            Some("正常"),
            false,
            Some(2),
            Some(30.0),
            None,
            Some(100_000_000.0),
            None,
            None,
            true,
        );
        assert!(!rej);
        assert!(flags.contains("炸板未回封(警惕)"));
        assert!(flags.contains("超爆量分歧(>25%)"));
    }

    #[test]
    fn rejects_one_word_and_overheated() {
        let (rej, flags) = negative_check(
            "600000",
            Some("正常"),
            true,
            Some(0),
            Some(0.01),
            None,
            Some(100_000_000.0),
            Some(6),
            Some("092500"),
            false,
        );
        assert!(rej);
        assert!(flags.contains("疑似一字独食(开盘一字+极低换手)"));
        assert!(flags.contains("连板高度>=6透支风险"));
    }
}
