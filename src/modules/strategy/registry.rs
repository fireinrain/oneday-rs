//! 策略注册表（对齐 `app/strategy/registry.py`）。
use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

use super::strategies;

/// 策略注册表：id → (label, modes)。顺序与源 `registry.STRATEGIES` 一致。
pub const STRATEGIES: [(&str, &str, &[&str]); 9] = [
    (
        "stock-skill",
        "短线情绪四大形态 (stock-skill)",
        &["弱转强", "新龙头卡位", "逆市加速", "高辨识度核心"],
    ),
    (
        "closing-5pct",
        "收盘涨幅>=5% 四模型 (closing-5pct)",
        &[
            "烂板弱转强",
            "高辨识度流动性聚光",
            "主升温和加速",
            "诱多出货(回避)",
            "普通涨停(观察)",
        ],
    ),
    (
        "long-kong-long",
        "龙空龙 · 有龙做龙无龙空仓 (long-kong-long)",
        &[
            "龙·分歧转一致回封",
            "龙·总龙头主升",
            "龙·弱转强试错",
            "空·退潮(回避)",
            "空·无龙(回避)",
        ],
    ),
    (
        "limit-up-pullback",
        "涨停缩量回调 (limit-up-pullback)",
        &[
            "首板·缩量回调企稳",
            "首板·缩量回调",
            "二板·缩量回调企稳",
            "二板·缩量回调",
            "放量回调·出货信号(回避)",
            "破位回调·缩量失效(回避)",
            "高位连板·回调(回避)",
            "深调破势·回调过深(回避)",
        ],
    ),
    (
        "trend-resonance",
        "趋势共振选股 (trend-resonance)",
        &[
            "回踩20均线企稳",
            "MACD零轴上金叉",
            "均线粘合突破",
            "缩量回调结束",
            "MACD金叉(零轴下)",
            "趋势确认(观察)",
        ],
    ),
    (
        "xuanxue-wuxing",
        "玄学黄道阴阳五行 (xuanxue-wuxing)",
        &[
            "五行共振·天时地利双击",
            "五行共振·日历宜攻",
            "五行共振·盘面顺势",
            "五行随缘·持仓观察",
            "黄道避险·建除凶日",
            "黄道避险·建除凶日x五行死囚",
            "黄道避险·多重不利叠加",
        ],
    ),
    (
        "money-flow",
        "龙头资金接力·三板主攻 (money-flow)",
        &[
            "龙头接力·三板主攻",
            "龙头接力·高标接力",
            "龙头接力·发酵试探",
            "龙头接力·退潮回避",
            "龙头接力·五板陷阱",
        ],
    ),
    (
        "ma-break",
        "MA20放量突破·缩量小阳 (ma-break)",
        &[
            "MA20突破·放量标准",
            "MA20突破·放量偏大",
            "MA20突破·量能不足(回避)",
            "MA20突破·放量过头(回避)",
        ],
    ),
    (
        "zhaban-dip-buy",
        "涨停炸板次日低吸 (zhaban-dip-buy)",
        &[
            "首板·炸板低吸",
            "二板·炸板低吸",
            "连板·炸板低吸",
            "高位炸板·回避",
            "多次炸板·回避",
            "巨量分歧·回避",
            "缩量炸板·回避",
            "弱势炸板·回避",
            "破位炸板·回避",
            "破均价线·回避",
            "收盘弱势·回避",
            "孤板无共振·回避",
            "尾盘炸板·回避",
            "非早板炸板·回避",
            "退潮炸板·回避",
        ],
    ),
];

/// 策略名称 → label（找不到返回名称本身）。
pub fn strategy_label(id: &str) -> String {
    STRATEGIES
        .iter()
        .find(|(k, _, _)| *k == id)
        .map(|(_, label, _)| label.to_string())
        .unwrap_or_else(|| id.to_string())
}

/// 按名称/别名分发到对应策略引擎。
pub async fn run_strategy(
    state: &AppState,
    name: &str,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    match name {
        "stock-skill" => strategies::stock_skill::run(state, date_from, date_to, params).await,
        "closing-5pct" | "closing_5pct" => {
            strategies::closing_5pct::run(state, date_from, date_to, params).await
        }
        "long-kong-long" | "long_kong_long" | "龙空龙" => {
            strategies::long_kong_long::run(state, date_from, date_to, params).await
        }
        "limit-up-pullback" | "limit_up_pullback" | "涨停缩量回调" => {
            strategies::limit_up_pullback::run(state, date_from, date_to, params).await
        }
        "trend-resonance" | "trend_resonance" | "趋势共振" => {
            strategies::trend_resonance::run(state, date_from, date_to, params).await
        }
        "xuanxue-wuxing" | "xuanxue_wuxing" | "玄学黄道阴阳五行" => {
            strategies::xuanxue_wuxing::run(state, date_from, date_to, params).await
        }
        "money-flow" | "money_flow" | "资金放量共振" => {
            strategies::money_flow::run(state, date_from, date_to, params).await
        }
        "ma-break" | "ma_break" | "MA20突破" => {
            strategies::ma_break::run(state, date_from, date_to, params).await
        }
        "zhaban-dip-buy" | "zhaban_dip_buy" | "涨停炸板次日低吸" | "涨停炸板低吸" => {
            strategies::zhaban_dip_buy::run(state, date_from, date_to, params).await
        }
        _ => Err(AppError::Other(format!("unknown strategy: {name}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strategy_modes_match_registry() {
        let ids: std::collections::HashSet<&str> = STRATEGIES.iter().map(|(k, _, _)| *k).collect();
        assert_eq!(ids.len(), 9);
        assert_eq!(
            strategy_label("stock-skill"),
            "短线情绪四大形态 (stock-skill)"
        );
        assert_eq!(strategy_label("nope"), "nope");
        assert_eq!(STRATEGIES[0].0, "stock-skill");
        assert_eq!(STRATEGIES[8].0, "zhaban-dip-buy");
    }
}
