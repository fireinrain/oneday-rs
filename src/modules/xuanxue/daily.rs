//! 逐日玄学要素（对齐 `app/xuanxue/calendar.py::daily`）：
//! 干支三柱、纳音、建除、旬空、农历、节气、五行旺相休囚死。
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Map, Value};

use super::calendar::{
    day_ganzhi, day_nayin, day_xunkong, gan_wx, jianchu, nayin_wx, wx_state, zhi_wx, zhi_yy, GAN,
    ZHI,
};
use super::jieqi_data::{JIEQI, JIEQI_NAMES};
use super::lunar::{day_in_chinese, month_in_chinese, solar_to_lunar, year_in_chinese};

fn stamp(d: NaiveDate) -> i64 {
    d.format("%Y%m%d0000").to_string().parse().unwrap_or(0)
}

type JieqiPair = (Option<(&'static str, i64)>, Option<(&'static str, i64)>);

/// 二十四节气中「上一节气」与「下一节气」。
pub fn prev_next_jieqi(d: NaiveDate) -> JieqiPair {
    let t = stamp(d);
    let mut prev: Option<(&'static str, i64)> = None;
    let mut next: Option<(&'static str, i64)> = None;
    for y in (d.year() - 1)..=(d.year() + 1) {
        if !(1900..=2100).contains(&y) {
            continue;
        }
        let idx = (y - 1900) as usize;
        for (i, v) in JIEQI[idx].iter().enumerate() {
            if *v == 0 {
                continue;
            }
            if *v <= t {
                if prev.map(|(_, pv)| *v > pv).unwrap_or(true) {
                    prev = Some((JIEQI_NAMES[i], *v));
                }
            } else if next.map(|(_, nv)| *v < nv).unwrap_or(true) {
                next = Some((JIEQI_NAMES[i], *v));
            }
        }
    }
    (prev, next)
}

/// 月支序号（子=0…亥=11），由最近一个「节」决定。
fn month_zhi_index(d: NaiveDate) -> usize {
    month_zhi_by(d, stamp(d))
}

/// 建除/农历口径：节气按**日期**比较（同日即换月，忽略时刻），与 lunar_python 的
/// `Lunar.getMonthZhi()` 一致；八字的月柱则用精确时刻（见 `year_month_index`）。
fn month_zhi_index_date(d: NaiveDate) -> usize {
    let ymd = d.format("%Y%m%d").to_string().parse::<i64>().unwrap_or(0) * 10000 + 2359;
    month_zhi_by(d, ymd)
}

fn month_zhi_by(d: NaiveDate, t: i64) -> usize {
    let mut best: Option<(i64, usize)> = None;
    for y in (d.year() - 1)..=d.year() {
        if !(1900..=2100).contains(&y) {
            continue;
        }
        let idx = (y - 1900) as usize;
        for term in (0..24).step_by(2) {
            let v = JIEQI[idx][term];
            if v == 0 || v > t {
                continue;
            }
            if best.map(|(bv, _)| v > bv).unwrap_or(true) {
                best = Some((v, term));
            }
        }
    }
    let term = best.map(|(_, i)| i).unwrap_or(0);
    // 小寒(0)→丑, 立春(2)→寅, … 大雪(22)→子
    (term / 2 + 1) % 12
}

/// 年柱、月柱干支索引（0~59）。
pub fn year_month_index(d: NaiveDate) -> (usize, usize) {
    let t = stamp(d);
    let lichun = if (1900..=2100).contains(&d.year()) {
        JIEQI[(d.year() - 1900) as usize][2]
    } else {
        0
    };
    let eff_year = if lichun != 0 && t >= lichun {
        d.year()
    } else {
        d.year() - 1
    };
    let year_idx = (eff_year - 4).rem_euclid(60) as usize;
    let mz = month_zhi_index(d);
    let order = (mz + 10) % 12; // 寅=0…丑=11
    let year_gan = year_idx % 10;
    let yin_gan = (year_gan * 2 + 2) % 10;
    let month_gan = (yin_gan + order) % 10;
    let month_idx = (0..60)
        .find(|i| i % 10 == month_gan && i % 12 == mz)
        .unwrap_or(0);
    (year_idx, month_idx)
}

const JIANCHU_NAMES: [&str; 12] = [
    "建", "除", "满", "平", "定", "执", "破", "危", "成", "收", "开", "闭",
];

/// 建除十二神（日支相对月支）。
pub fn zhi_xing(d: NaiveDate) -> &'static str {
    let day_branch = super::calendar::jiazi_index(d) % 12;
    let month_branch = month_zhi_index_date(d);
    JIANCHU_NAMES[(day_branch + 12 - month_branch) % 12]
}

/// 完整逐日玄学要素；超出农历数据范围返回 None。
pub fn daily(d: NaiveDate) -> Option<Value> {
    let lunar = solar_to_lunar(d)?;
    let day_idx = super::calendar::jiazi_index(d);
    let (year_idx, month_idx) = year_month_index(d);
    let day_gz = day_ganzhi(d);
    let yg = GAN[year_idx % 10];
    let yz = ZHI[year_idx % 12];
    let mg = GAN[month_idx % 10];
    let mz = ZHI[month_idx % 12];
    let dg = GAN[day_idx % 10];
    let dz = ZHI[day_idx % 12];
    let month_zhi = ZHI[month_zhi_index(d)];
    let month_ling_wx = zhi_wx(month_zhi).unwrap_or("土");
    let state = wx_state(month_ling_wx);
    let attack: Vec<&str> = state
        .iter()
        .filter(|(_, s)| *s == "旺" || *s == "相")
        .map(|(w, _)| *w)
        .collect();
    let avoid: Vec<&str> = state
        .iter()
        .filter(|(_, s)| *s == "死" || *s == "囚")
        .map(|(w, _)| *w)
        .collect();
    let jc = zhi_xing(d);
    let (grade, cap, note) = jianchu(jc).unwrap_or(("平", 0.8, ""));
    let nayin = day_nayin(d);
    let (prev, next) = prev_next_jieqi(d);
    let state_map: Map<String, Value> = state
        .iter()
        .map(|(w, s)| (w.to_string(), Value::from(*s)))
        .collect();
    Some(json!({
        "ymd": d.format("%Y%m%d").to_string(),
        "year_ganzhi": format!("{yg}{yz}"),
        "month_ganzhi": format!("{mg}{mz}"),
        "day_ganzhi": day_gz,
        "year_wx": gan_wx(yg).unwrap_or(""),
        "month_wx": gan_wx(mg).unwrap_or(""),
        "day_wx": gan_wx(dg).unwrap_or(""),
        "day_zhi_wx": zhi_wx(dz).unwrap_or(""),
        "day_yinyang": zhi_yy(dz).unwrap_or(""),
        "month_ling_wx": month_ling_wx,
        "wx_state": state_map,
        "attack_wx": attack,
        "avoid_wx": avoid,
        "jianchu": jc,
        "jianchu_grade": grade,
        "jianchu_cap": cap,
        "jianchu_note": note,
        "day_nayin": nayin,
        "day_nayin_wx": nayin_wx(nayin).unwrap_or(""),
        "xunkong": day_xunkong(d),
        "lunar_year": year_in_chinese(lunar.year),
        "lunar_month": month_in_chinese(lunar.month, lunar.is_leap),
        "lunar_day": day_in_chinese(lunar.day),
        "prev_jieqi": prev.map(|(n, _)| n).unwrap_or(""),
        "next_jieqi": next.map(|(n, _)| n).unwrap_or(""),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, dd: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, dd).unwrap()
    }

    // oracle: lunar_python 1.4.8 EightChar + Lunar
    #[test]
    fn pillars_and_jianchu_match_oracle() {
        for (date, y, m, dd, jx) in [
            (d(2026, 12, 24), "丙午", "庚子", "壬申", "成"),
            (d(2026, 9, 24), "丙午", "丁酉", "辛丑", "定"),
            (d(2025, 1, 29), "甲辰", "丁丑", "戊戌", "收"),
            (d(2000, 1, 1), "己卯", "丙子", "戊午", "破"),
            (d(2024, 2, 4), "癸卯", "乙丑", "戊戌", "成"),
            (d(2024, 2, 5), "甲辰", "丙寅", "己亥", "收"),
            (d(2025, 2, 2), "甲辰", "丁丑", "壬寅", "除"),
            (d(2025, 2, 3), "甲辰", "丁丑", "癸卯", "除"),
        ] {
            let v = daily(date).unwrap();
            assert_eq!(v["year_ganzhi"], y, "{date}");
            assert_eq!(v["month_ganzhi"], m, "{date}");
            assert_eq!(v["day_ganzhi"], dd, "{date}");
            assert_eq!(v["jianchu"], jx, "{date}");
        }
    }

    #[test]
    fn jieqi_neighbors() {
        let (prev, next) = prev_next_jieqi(d(2026, 12, 24));
        assert_eq!(prev.map(|x| x.0), Some("冬至"));
        assert_eq!(next.map(|x| x.0), Some("小寒"));
        let (prev, next) = prev_next_jieqi(d(2025, 2, 2));
        assert_eq!(prev.map(|x| x.0), Some("大寒"));
        assert_eq!(next.map(|x| x.0), Some("立春"));
    }

    #[test]
    fn full_daily_shape() {
        let v = daily(d(2026, 9, 24)).unwrap();
        assert_eq!(v["lunar_month"], "八");
        assert_eq!(v["lunar_day"], "十四");
        assert_eq!(v["xunkong"], "辰巳");
        assert_eq!(v["day_nayin"], "壁上土");
        assert_eq!(v["month_ling_wx"], "金");
        assert!(v["wx_state"].get("金").is_some());
        assert!(v["attack_wx"]
            .as_array()
            .map(|a| !a.is_empty())
            .unwrap_or(false));
        assert!(daily(d(1899, 12, 31)).is_none());
    }
}
