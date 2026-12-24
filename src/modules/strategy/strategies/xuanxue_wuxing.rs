//! 玄学黄道阴阳五行策略引擎（对齐 `app/strategy/xuanxue_wuxing.py`）。
use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::db::RowMap;
use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

use crate::modules::strategy::factors::{
    is_a_share, pack_meta, param_bool, param_f64, param_i64, py_round, row_f64, row_str,
};
use crate::modules::xuanxue::daily;
use crate::modules::xuanxue::industry_wx;

const STRATEGY: &str = "xuanxue-wuxing";
const WX_SET: [&str; 5] = ["金", "木", "水", "火", "土"];

const MERCURY_RETROGRADE_2026: [(&str, &str); 3] = [
    ("20260226", "20260320"),
    ("20260629", "20260723"),
    ("20261024", "20261113"),
];

fn lunar_day_num(ld: &str) -> i64 {
    match ld {
        "初一" => 1,
        "初二" => 2,
        "初三" => 3,
        "初四" => 4,
        "初五" => 5,
        "初六" => 6,
        "初七" => 7,
        "初八" => 8,
        "初九" => 9,
        "初十" => 10,
        "十一" => 11,
        "十二" => 12,
        "十三" => 13,
        "十四" => 14,
        "十五" => 15,
        "十六" => 16,
        "十七" => 17,
        "十八" => 18,
        "十九" => 19,
        "二十" => 20,
        "廿一" => 21,
        "廿二" => 22,
        "廿三" => 23,
        "廿四" => 24,
        "廿五" => 25,
        "廿六" => 26,
        "廿七" => 27,
        "廿八" => 28,
        "廿九" => 29,
        "三十" => 30,
        _ => 15,
    }
}

fn favorable_jieqi(name: &str) -> bool {
    matches!(
        name,
        "立春" | "雨水" | "惊蛰" | "春分" | "谷雨" | "小暑" | "霜降" | "冬至"
    )
}

fn moon_adj(cal: &Value, enabled: bool) -> f64 {
    if !enabled {
        return 1.0;
    }
    let ld = cal.get("lunar_day").and_then(Value::as_str).unwrap_or("");
    if ld.is_empty() {
        return 1.0;
    }
    let day_num = lunar_day_num(ld);
    if (14..=16).contains(&day_num) {
        return 0.85;
    }
    if day_num >= 28 || day_num <= 3 {
        return 1.10;
    }
    1.0
}

fn jieqi_adj(cal: &Value, enabled: bool) -> f64 {
    if !enabled {
        return 1.0;
    }
    let prev = cal.get("prev_jieqi").and_then(Value::as_str).unwrap_or("");
    let next = cal.get("next_jieqi").and_then(Value::as_str).unwrap_or("");
    if favorable_jieqi(prev) || favorable_jieqi(next) {
        1.12
    } else {
        1.0
    }
}

fn mercury_adj(date_str: &str, enabled: bool) -> f64 {
    if !enabled {
        return 1.0;
    }
    for (s, e) in MERCURY_RETROGRADE_2026 {
        if date_str >= s && date_str <= e {
            return 0.80;
        }
    }
    1.0
}

fn classify(
    wx: &str,
    attack: &[String],
    avoid: &[String],
    strong: &[String],
    jc_grade: &str,
    env_mult: f64,
    avoid_on_xiong: bool,
) -> (i64, Option<&'static str>) {
    let has = |v: &[String], x: &str| v.iter().any(|s| s == x);
    if avoid_on_xiong && jc_grade == "凶" {
        if has(avoid, wx) {
            return (4, Some("黄道避险·建除凶日x五行死囚"));
        }
        return (4, Some("黄道避险·建除凶日"));
    }
    if jc_grade == "凶" && env_mult < 0.5 {
        return (4, Some("黄道避险·多重不利叠加"));
    }
    if has(attack, wx) && has(strong, wx) {
        return (0, Some("五行共振·天时地利双击"));
    }
    if has(attack, wx) {
        return (1, Some("五行共振·日历宜攻"));
    }
    if has(strong, wx) {
        return (2, Some("五行共振·盘面顺势"));
    }
    if env_mult >= 0.5 {
        (3, Some("五行随缘·持仓观察"))
    } else {
        (3, None)
    }
}

fn base_score(tier: i64) -> f64 {
    match tier {
        0 => 85.0,
        1 => 70.0,
        2 => 55.0,
        3 => 35.0,
        4 => 10.0,
        _ => 0.0,
    }
}

struct Cand {
    name: Option<String>,
    industry: Option<String>,
    wx: String,
    amount: f64,
    price: f64,
}

pub async fn run(
    state: &AppState,
    date_from: &str,
    date_to: &str,
    params: &Map<String, Value>,
) -> AppResult<Vec<RowMap>> {
    let min_amount =
        param_f64(params, "min_amount", 300_000_000.0).map_err(crate::error::AppError::Other)?;
    let top_n = param_i64(params, "top_n", 30).map_err(crate::error::AppError::Other)?;
    let use_moon = param_bool(params, "use_moon", true);
    let use_jieqi = param_bool(params, "use_jieqi", true);
    let use_mercury = param_bool(params, "use_mercury", true);
    let avoid_on_xiong = param_bool(params, "avoid_on_xiong", true);

    let date_from = date_from.replace('-', "");
    let date_to = date_to.replace('-', "");

    let all_dates = store::trading_dates(&state.db).await?;
    let dates: Vec<String> = all_dates
        .into_iter()
        .filter(|d| d.as_str() >= date_from.as_str() && d.as_str() <= date_to.as_str())
        .collect();
    if dates.is_empty() {
        return Ok(vec![]);
    }

    let mut signals: Vec<RowMap> = Vec::new();
    for d in &dates {
        let Some(nd) = crate::time::parse_ymd(d) else {
            continue;
        };
        let Some(cal) = daily::daily(nd) else {
            continue;
        };
        let attack_wx: Vec<String> = cal
            .get("attack_wx")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let avoid_wx: Vec<String> = cal
            .get("avoid_wx")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let jianchu = cal
            .get("jianchu")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let jc_grade = cal
            .get("jianchu_grade")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let day_wx = cal
            .get("day_wx")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let day_ganzhi = cal
            .get("day_ganzhi")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let m_adj = moon_adj(&cal, use_moon);
        let j_adj = jieqi_adj(&cal, use_jieqi);
        let merc_adj = mercury_adj(d, use_mercury);
        let env_mult = m_adj * j_adj * merc_adj;

        let zt_rows = store::get_pool(&state.db, "limit_up", d, d).await?;
        let ss_rows = store::get_snapshot(&state.db, d).await?;

        let mut cand_order: Vec<String> = Vec::new();
        let mut cand_map: HashMap<String, Cand> = HashMap::new();
        for r in &zt_rows {
            let Some(code) = r.get("code").and_then(Value::as_str) else {
                continue;
            };
            if code.is_empty() || !is_a_share(code) {
                continue;
            }
            let industry = row_str(r, "industry");
            let wx = industry_wx(industry.as_deref().unwrap_or(""))
                .unwrap_or("")
                .to_string();
            if !cand_map.contains_key(code) {
                cand_order.push(code.to_string());
            }
            cand_map.insert(
                code.to_string(),
                Cand {
                    name: row_str(r, "name"),
                    industry,
                    wx,
                    amount: row_f64(r, "amount").unwrap_or(0.0),
                    price: row_f64(r, "price").unwrap_or(0.0),
                },
            );
        }

        let mut sn_map: HashMap<String, String> = HashMap::new();
        for r in &ss_rows {
            let Some(code) = r.get("code").and_then(Value::as_str) else {
                continue;
            };
            if code.is_empty() || !is_a_share(code) {
                continue;
            }
            let name = row_str(r, "name").unwrap_or_default().trim().to_string();
            let up = name.to_uppercase();
            if up.starts_with("ST") || up.starts_with("*ST") {
                continue;
            }
            sn_map.insert(code.to_string(), name);
        }

        let mut wx_cnt: HashMap<String, i64> = HashMap::new();
        for c in cand_map.values() {
            if !c.wx.is_empty() {
                *wx_cnt.entry(c.wx.clone()).or_insert(0) += 1;
            }
        }
        let tot_zt: i64 = wx_cnt.values().sum();
        let mut strong_wx: Vec<String> = Vec::new();
        if tot_zt != 0 {
            for w in WX_SET {
                let n = wx_cnt.get(w).copied().unwrap_or(0);
                if (n as f64) / (tot_zt as f64) > 0.2 {
                    strong_wx.push(w.to_string());
                }
            }
            strong_wx.sort_by(|a, b| {
                let na = wx_cnt.get(a).copied().unwrap_or(0);
                let nb = wx_cnt.get(b).copied().unwrap_or(0);
                nb.cmp(&na)
            });
        }

        for code in &cand_order {
            let Some(c) = cand_map.get(code) else {
                continue;
            };
            if c.amount < min_amount {
                continue;
            }
            let wx = &c.wx;
            if wx.is_empty() {
                continue;
            }
            let name: String = match c.name.as_deref() {
                Some(n) if !n.is_empty() => n.to_string(),
                _ => match sn_map.get(code) {
                    Some(n) => n.clone(),
                    None => code.clone(),
                },
            };

            let (tier, mode) = classify(
                wx,
                &attack_wx,
                &avoid_wx,
                &strong_wx,
                &jc_grade,
                env_mult,
                avoid_on_xiong,
            );
            let Some(mode) = mode else {
                continue;
            };
            let final_score = py_round((base_score(tier) * env_mult).min(100.0), 1);

            let price_val: Value = if c.price != 0.0 {
                Value::from(c.price)
            } else {
                Value::from(0i64)
            };
            let industry_val: Value = match &c.industry {
                Some(s) => Value::from(s.clone()),
                None => Value::Null,
            };
            let meta_json = pack_meta(&[
                ("wx", Value::from(wx.as_str())),
                ("tier", Value::from(tier)),
                ("day_ganzhi", Value::from(day_ganzhi.as_str())),
                ("day_wx", Value::from(day_wx.as_str())),
                ("jianchu", Value::from(jianchu.as_str())),
                ("jianchu_grade", Value::from(jc_grade.as_str())),
                ("attack_wx", Value::from(attack_wx.join(","))),
                ("strong_wx", Value::from(strong_wx.join(","))),
                ("moon_adj", Value::from(py_round(m_adj, 2))),
                ("jieqi_adj", Value::from(py_round(j_adj, 2))),
                ("mercury_adj", Value::from(py_round(merc_adj, 2))),
                ("env_mult", Value::from(py_round(env_mult, 2))),
                ("industry", industry_val),
            ]);

            let mut m = Map::new();
            m.insert("date".into(), Value::from(d.as_str()));
            m.insert("code".into(), Value::from(code.as_str()));
            m.insert("name".into(), Value::from(name));
            m.insert("strategy".into(), Value::from(STRATEGY));
            m.insert("mode".into(), Value::from(mode));
            m.insert("score".into(), Value::from(final_score));
            m.insert("price".into(), price_val);
            m.insert("meta_json".into(), Value::from(meta_json));
            signals.push(m);
        }
    }

    Ok(super::dedup_top_n(signals, top_n, dates.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lunar_and_jieqi_adjustments() {
        let cal =
            serde_json::json!({"lunar_day": "十五", "prev_jieqi": "立春", "next_jieqi": "雨水"});
        assert_eq!(moon_adj(&cal, true), 0.85);
        assert_eq!(moon_adj(&cal, false), 1.0);
        assert_eq!(jieqi_adj(&cal, true), 1.12);
        let cal2 =
            serde_json::json!({"lunar_day": "初一", "prev_jieqi": "大寒", "next_jieqi": "立春"});
        assert_eq!(moon_adj(&cal2, true), 1.10);
        assert_eq!(jieqi_adj(&cal2, true), 1.12);
        let cal3 =
            serde_json::json!({"lunar_day": "二十", "prev_jieqi": "清明", "next_jieqi": "立夏"});
        assert_eq!(moon_adj(&cal3, true), 1.0);
        assert_eq!(jieqi_adj(&cal3, true), 1.0);
    }

    #[test]
    fn mercury_adjustments() {
        assert_eq!(mercury_adj("20260301", true), 0.80);
        assert_eq!(mercury_adj("20260321", true), 1.0);
        assert_eq!(mercury_adj("20260301", false), 1.0);
        assert_eq!(mercury_adj("20260226", true), 0.80);
        assert_eq!(mercury_adj("20260320", true), 0.80);
    }

    #[test]
    fn classify_priority() {
        let attack = vec!["火".to_string()];
        let avoid = vec!["水".to_string()];
        let strong = vec!["火".to_string(), "金".to_string()];
        assert_eq!(
            classify("火", &attack, &avoid, &strong, "成", 1.0, true),
            (0, Some("五行共振·天时地利双击"))
        );
        assert_eq!(
            classify("水", &attack, &avoid, &strong, "凶", 1.0, true),
            (4, Some("黄道避险·建除凶日x五行死囚"))
        );
        assert_eq!(
            classify("火", &attack, &avoid, &strong, "凶", 1.0, false),
            (0, Some("五行共振·天时地利双击"))
        );
        assert_eq!(
            classify("木", &attack, &avoid, &strong, "凶", 0.4, false),
            (4, Some("黄道避险·多重不利叠加"))
        );
        assert_eq!(
            classify("木", &attack, &avoid, &strong, "成", 0.4, true),
            (3, None)
        );
        assert_eq!(
            classify("木", &attack, &avoid, &strong, "成", 0.5, true),
            (3, Some("五行随缘·持仓观察"))
        );
        assert_eq!(
            classify("金", &attack, &avoid, &strong, "成", 1.0, true),
            (2, Some("五行共振·盘面顺势"))
        );
    }
}
