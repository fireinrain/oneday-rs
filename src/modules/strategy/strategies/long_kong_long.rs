//! 龙空龙模式信号引擎（对齐 `app/strategy/long_kong_long.py`）。
use std::cmp::Ordering;

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use crate::modules::strategy::factors::{
    classify_cycle, is_st, pack_meta, param_i64, py_round, py_slice_len, row_f64, row_str,
    seal_time_seconds,
};
use crate::modules::strategy::negative_list::negative_check;

const STRATEGY: &str = "long-kong-long";
const ENV_HOT: &str = "主升";
const ENV_FERMENT: &str = "发酵";
const ENV_CHOPPY: &str = "震荡";
const ENV_EBB: &str = "退潮";

fn consec_or_one(x: &RowMap) -> i64 {
    match x.get("consecutive").and_then(Value::as_i64) {
        Some(v) if v != 0 => v,
        _ => 1,
    }
}

fn consec_or_zero(x: &RowMap) -> i64 {
    x.get("consecutive").and_then(Value::as_i64).unwrap_or(0)
}

fn tradable(x: &RowMap) -> bool {
    let (rejected, _) = negative_check(
        x.get("code").and_then(Value::as_str).unwrap_or(""),
        x.get("name").and_then(Value::as_str),
        true,
        x.get("break_count").and_then(Value::as_i64),
        row_f64(x, "turnover"),
        row_f64(x, "float_mv"),
        row_f64(x, "amount"),
        x.get("consecutive").and_then(Value::as_i64),
        x.get("first_seal").and_then(Value::as_str),
        false,
    );
    !rejected
}

struct LeaderInfo {
    height: i64,
    unique: bool,
    ladder: i64,
    industry: String,
}

/// 定龙：身位最高，其次封板最早、成交额最大；统计唯一性与板块梯队。
fn pick_leader(lu: &[&RowMap]) -> (Option<usize>, Option<LeaderInfo>) {
    let mut cands: Vec<usize> = (0..lu.len()).filter(|i| tradable(lu[*i])).collect();
    if cands.is_empty() {
        return (None, None);
    }
    cands.sort_by(|&ia, &ib| {
        let a = lu[ia];
        let b = lu[ib];
        let ka = (
            -consec_or_zero(a),
            seal_time_seconds(a.get("first_seal").and_then(Value::as_str)).unwrap_or(1_000_000_000),
            -row_f64(a, "amount").unwrap_or(0.0),
        );
        let kb = (
            -consec_or_zero(b),
            seal_time_seconds(b.get("first_seal").and_then(Value::as_str)).unwrap_or(1_000_000_000),
            -row_f64(b, "amount").unwrap_or(0.0),
        );
        ka.0.cmp(&kb.0)
            .then_with(|| ka.1.cmp(&kb.1))
            .then_with(|| ka.2.partial_cmp(&kb.2).unwrap_or(Ordering::Equal))
    });
    let leader_idx = cands[0];
    let leader = lu[leader_idx];
    let h = consec_or_one(leader);
    let same = cands.iter().filter(|&&i| consec_or_one(lu[i]) == h).count();
    let ind = row_str(leader, "industry").unwrap_or_default();
    let ladder = cands
        .iter()
        .filter(|&&i| row_str(lu[i], "industry").unwrap_or_default() == ind)
        .count() as i64;
    (
        Some(leader_idx),
        Some(LeaderInfo {
            height: h,
            unique: same == 1,
            ladder,
            industry: ind,
        }),
    )
}

#[allow(clippy::too_many_arguments)]
fn make_signal(
    d: &str,
    x: &RowMap,
    mode: &str,
    score: f64,
    confirm: &str,
    env: &str,
    info: &LeaderInfo,
) -> RowMap {
    let industry_val: Value = if !info.industry.is_empty() {
        Value::from(info.industry.clone())
    } else {
        x.get("industry").cloned().unwrap_or(Value::Null)
    };
    let turnover_val: Value = match row_f64(x, "turnover") {
        Some(t) if t != 0.0 => Value::from(py_round(t, 2)),
        _ => Value::Null,
    };
    let meta_json = pack_meta(&[
        ("confirm", Value::from(confirm)),
        ("env", Value::from(env)),
        ("consecutive", Value::from(info.height)),
        ("unique", Value::from(info.unique)),
        ("ladder", Value::from(info.ladder)),
        ("industry", industry_val),
        (
            "break_count",
            x.get("break_count").cloned().unwrap_or(Value::Null),
        ),
        ("turnover", turnover_val),
        ("amount", x.get("amount").cloned().unwrap_or(Value::Null)),
        (
            "first_seal",
            x.get("first_seal").cloned().unwrap_or(Value::Null),
        ),
    ]);

    let mut m = Map::new();
    m.insert("date".into(), Value::from(d));
    m.insert("code".into(), x.get("code").cloned().unwrap_or(Value::Null));
    m.insert("name".into(), x.get("name").cloned().unwrap_or(Value::Null));
    m.insert("strategy".into(), Value::from(STRATEGY));
    m.insert("mode".into(), Value::from(mode));
    m.insert(
        "price".into(),
        x.get("price").cloned().unwrap_or(Value::Null),
    );
    m.insert("score".into(), Value::from(py_round(score.min(100.0), 1)));
    m.insert("meta_json".into(), Value::from(meta_json));
    m
}

pub async fn run(
    state: &AppState,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    let min_height = param_i64(params, "min_height", 3).map_err(crate::error::AppError::Other)?;
    let breadth_min = param_i64(params, "breadth_min", 2).map_err(crate::error::AppError::Other)?;
    let max_per_day = param_i64(params, "max_per_day", 3).map_err(crate::error::AppError::Other)?;

    let all_dates = store::trading_dates(&state.db).await?;
    let dates: Vec<String> = all_dates
        .iter()
        .filter(|d| d.as_str() >= date_from && d.as_str() <= date_to)
        .cloned()
        .collect();
    if dates.is_empty() {
        return Ok(vec![]);
    }

    let prior: Vec<&String> = all_dates
        .iter()
        .filter(|d| d.as_str() < dates[0].as_str())
        .collect();
    let start_q = prior
        .last()
        .map(|s| s.to_string())
        .unwrap_or_else(|| dates[0].clone());
    let amt = store::get_market_amount(
        &state.db,
        &start_q,
        dates.last().map(|s| s.as_str()).unwrap_or(""),
    )
    .await?;
    let mut prev_amount: Option<f64> = if start_q != dates[0] {
        amt.get(&start_q)
            .and_then(|r| r.get("total_amount"))
            .and_then(Value::as_f64)
    } else {
        None
    };

    let mut signals: Vec<RowMap> = Vec::new();
    for d in &dates {
        let lu_rows = store::get_pool(&state.db, "limit_up", d, d).await?;
        let br_rows = store::get_pool(&state.db, "break", d, d).await?;
        let dt_rows = store::get_pool(&state.db, "limit_down", d, d).await?;

        let lu: Vec<&RowMap> = lu_rows
            .iter()
            .filter(|x| !is_st(x.get("name").and_then(Value::as_str)))
            .collect();
        let br: Vec<&RowMap> = br_rows
            .iter()
            .filter(|x| !is_st(x.get("name").and_then(Value::as_str)))
            .collect();
        let dt: Vec<&RowMap> = dt_rows
            .iter()
            .filter(|x| !is_st(x.get("name").and_then(Value::as_str)))
            .collect();

        let zt = lu.len() as i64;
        let zb = br.len() as i64;
        let dn = dt.len() as i64;
        let attempt = zt + zb;
        let seal_rate = if attempt != 0 {
            py_round(zt as f64 / attempt as f64 * 100.0, 1)
        } else {
            0.0
        };
        let max_height = if lu.is_empty() {
            0
        } else {
            lu.iter().map(|x| consec_or_one(x)).max().unwrap_or(0)
        };

        let amount = amt
            .get(d)
            .and_then(|r| r.get("total_amount"))
            .and_then(Value::as_f64);
        let chg: Option<f64> = match (amount, prev_amount) {
            (Some(a), Some(p)) => Some(py_round(a - p, 1)),
            _ => None,
        };
        if amount.is_some() {
            prev_amount = amount;
        }

        let env = classify_cycle(zt, dn, seal_rate, max_height, chg);
        let (leader_idx, info) = pick_leader(&lu);

        let mut day: Vec<RowMap> = Vec::new();
        let qualified = match (&leader_idx, &info) {
            (Some(_), Some(inf)) => {
                inf.height >= min_height
                    && (inf.unique || inf.ladder >= 3)
                    && inf.ladder >= breadth_min
            }
            _ => false,
        };

        if (env == ENV_HOT || env == ENV_FERMENT) && qualified {
            if let (Some(li), Some(inf)) = (leader_idx, info.as_ref()) {
                let leader = lu[li];
                let h = inf.height;
                let bc = leader
                    .get("break_count")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if bc >= 1 {
                    day.push(make_signal(
                        d,
                        leader,
                        "龙·分歧转一致回封",
                        (86 + h.min(5) * 2) as f64,
                        "龙头炸板后回封=分歧转一致，次日承接确认则介入",
                        env,
                        inf,
                    ));
                } else {
                    let mut sc = 80 + h.min(5) * 2;
                    if inf.unique {
                        sc += 4;
                    }
                    day.push(make_signal(
                        d,
                        leader,
                        "龙·总龙头主升",
                        sc as f64,
                        "身位最高且唯一/梯队完整，主升期重仓，不加仓不T",
                        env,
                        inf,
                    ));
                }
                // 启动期试错：2板烂板回封
                for x in &lu {
                    if x.get("code") == leader.get("code") || !tradable(x) {
                        continue;
                    }
                    if consec_or_one(x) == 2
                        && x.get("break_count").and_then(Value::as_i64).unwrap_or(0) >= 1
                    {
                        day.push(make_signal(
                            d,
                            x,
                            "龙·弱转强试错",
                            70.0,
                            "启动/破局期2板烂板回封，次日弱转强确认试错",
                            env,
                            inf,
                        ));
                        break;
                    }
                }
            }
        } else {
            let (mode, reason) = if env == ENV_EBB {
                ("空·退潮(回避)", "退潮/冰点：强制空仓，不参与跟风与抄底")
            } else if env == ENV_CHOPPY {
                ("空·无龙(回避)", "震荡/混沌：无唯一领头羊，空仓等待")
            } else {
                (
                    "空·无龙(回避)",
                    "主升/发酵但无合格总龙头(身位/唯一性/梯队不达标)，无龙空仓",
                )
            };
            if let (Some(li), Some(inf)) = (leader_idx, info.as_ref()) {
                day.push(make_signal(d, lu[li], mode, 40.0, reason, env, inf));
            }
        }

        day.sort_by(|a, b| {
            let sa = row_f64(a, "score").unwrap_or(0.0);
            let sb = row_f64(b, "score").unwrap_or(0.0);
            sb.partial_cmp(&sa).unwrap_or(Ordering::Equal)
        });
        let take = py_slice_len(day.len(), max_per_day);
        day.truncate(take);
        signals.extend(day);
    }

    Ok(signals)
}

#[cfg(test)]
mod tests {
    #[test]
    fn smoke_module_compiles() {
        let _ = super::STRATEGY;
    }

    #[test]
    fn empty_map_helpers() {
        let m = serde_json::Map::new();
        assert_eq!(super::consec_or_one(&m), 1);
        assert_eq!(super::consec_or_zero(&m), 0);
        let _ = std::collections::HashMap::<String, i64>::new();
    }
}
