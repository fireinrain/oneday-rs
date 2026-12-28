//! 逐日玄学要素（对齐 `app/xuanxue/calendar.py::daily`）。
//!
//! 历法、干支、纳音、旬空、建除、节气均使用 `tyme4rs`（Q-003），不再维护手写年表/节气表。
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Map, Value};
use tyme4rs::tyme::culture::Duty;
use tyme4rs::tyme::solar::{SolarDay, SolarTerm, SolarTime};
use tyme4rs::tyme::{Culture, Tyme};

use super::calendar::{gan_wx, jianchu, nayin_wx, wx_state, zhi_wx, zhi_yy};
use super::lunar::{month_in_chinese, year_in_chinese};

fn solar_day(d: NaiveDate) -> Option<SolarDay> {
    SolarDay::new(d.year() as isize, d.month() as usize, d.day() as usize).ok()
}

/// 当日 00:00:00 的 SolarTime（对应源 `Solar.fromYmd(y, m, d)`）。
fn solar_time(d: NaiveDate) -> Option<SolarTime> {
    SolarTime::new(
        d.year() as isize,
        d.month() as usize,
        d.day() as usize,
        0,
        0,
        0,
    )
    .ok()
}

/// 上一节气 / 下一节气名称（与 lunar_python `getPrevJieQi()` / `getNextJieQi()` 同口径：
/// 与当日 00:00:00 比较，上一节气含当前时刻，下一节气严格晚于当前时刻）。
pub fn prev_next_jieqi(d: NaiveDate) -> (Option<String>, Option<String>) {
    let Some(st) = solar_time(d) else {
        return (None, None);
    };
    let prev: SolarTerm = st.get_term();
    let next: SolarTerm = prev.next(1);
    (Some(prev.get_name()), Some(next.get_name()))
}

fn exact_term_date(term: &SolarTerm) -> NaiveDate {
    let st = term.get_julian_day().get_solar_time();
    NaiveDate::from_ymd_opt(
        st.get_year() as i32,
        st.get_month() as u32,
        st.get_day() as u32,
    )
    .unwrap_or_else(|| NaiveDate::from_ymd_opt(1900, 1, 1).unwrap())
}

/// 源 `Lunar.getZhiXing()` 使用的「日期口径」月支（0=子…11=亥）：
/// 交节当天（按节气**精确时刻所在日期**）即算新月，与八字月柱（精确到时刻）不同。
fn month_branch_by_date(d: NaiveDate, sd: &SolarDay) -> usize {
    let mut term: SolarTerm = sd.get_term_day().get_solar_term();
    // tyme4rs 的 `SolarTerm::get_solar_day()` 为日中午粗略值，节气在午夜附近时会差 1 天；
    // 这里用精确儒略日换算出的公历日做局部修正（最多 ±1 天）。
    if exact_term_date(&term) > d {
        term = term.next(-1);
    }
    for _ in 0..2 {
        let nt = term.next(1);
        if exact_term_date(&nt) <= d {
            term = nt;
        } else {
            break;
        }
    }
    (term.get_index().div_ceil(2)) % 12
}

/// 完整逐日玄学要素；非法日期返回 None。
pub fn daily(d: NaiveDate) -> Option<Value> {
    let sd = solar_day(d)?;
    let st = solar_time(d)?;

    // 干支三柱 + 纳音：按 00:00:00 精确到时刻的八字（与源 `Solar.fromYmd().getLunar().getEightChar()` 一致）
    let ec = st.get_sixty_cycle_hour().get_eight_char();
    let y_cycle = ec.get_year();
    let m_cycle = ec.get_month();
    let d_cycle = ec.get_day();

    let yg = y_cycle.get_heaven_stem().get_name();
    let yz = y_cycle.get_earth_branch().get_name();
    let mg = m_cycle.get_heaven_stem().get_name();
    let mz = m_cycle.get_earth_branch().get_name();
    let dg = d_cycle.get_heaven_stem().get_name();
    let dz = d_cycle.get_earth_branch().get_name();

    let month_ling_wx = zhi_wx(&mz).unwrap_or("土");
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

    // 建除十二神：对齐源 `Lunar.getZhiXing()`——它用的 `__monthZhiIndex` 按**日期**比较节气
    // （交节当天即算新月，`__computeMonth` 中 `symd <= ymd < end.toYmd()`），
    // 与八字月柱（精确时刻）不同。
    let date_month_branch = month_branch_by_date(d, &sd);
    let duty_index = (d_cycle.get_earth_branch().get_index() as isize - date_month_branch as isize)
        .rem_euclid(12);
    let jc = Duty::from_index(duty_index).get_name();
    let (grade, cap, note) = jianchu(&jc).unwrap_or(("平", 0.8, ""));

    // 纳音与旬空（tyme4rs SixtyCycle：Sound / 旬空 = 额外两个地支）
    let nayin = d_cycle.get_sound().get_name();
    let xunkong: String = d_cycle
        .get_extra_earth_branches()
        .iter()
        .map(|b| b.get_name())
        .collect();

    // 农历日期（tyme4rs LunarDay / LunarMonth）
    let lunar_day = sd.get_lunar_day();
    let lunar_month = lunar_day.get_lunar_month();
    let lunar_year_num = lunar_month.get_year() as i32;
    let lunar_month_num = lunar_month.get_month() as u32;
    let lunar_leap = lunar_month.is_leap();
    let lunar_day_name = lunar_day.get_name();

    let (prev, next) = prev_next_jieqi(d);

    let state_map: Map<String, Value> = state
        .iter()
        .map(|(w, s)| (w.to_string(), Value::from(*s)))
        .collect();
    Some(json!({
        "ymd": d.format("%Y%m%d").to_string(),
        "year_ganzhi": format!("{yg}{yz}"),
        "month_ganzhi": format!("{mg}{mz}"),
        "day_ganzhi": format!("{dg}{dz}"),
        "year_wx": gan_wx(&yg).unwrap_or(""),
        "month_wx": gan_wx(&mg).unwrap_or(""),
        "day_wx": gan_wx(&dg).unwrap_or(""),
        "day_zhi_wx": zhi_wx(&dz).unwrap_or(""),
        "day_yinyang": zhi_yy(&dz).unwrap_or(""),
        "month_ling_wx": month_ling_wx,
        "wx_state": state_map,
        "attack_wx": attack,
        "avoid_wx": avoid,
        "jianchu": jc,
        "jianchu_grade": grade,
        "jianchu_cap": cap,
        "jianchu_note": note,
        "day_nayin": nayin,
        "day_nayin_wx": nayin_wx(&nayin).unwrap_or(""),
        "xunkong": xunkong,
        "lunar_year": year_in_chinese(lunar_year_num),
        "lunar_month": month_in_chinese(lunar_month_num, lunar_leap),
        "lunar_day": lunar_day_name,
        "prev_jieqi": prev.unwrap_or_default(),
        "next_jieqi": next.unwrap_or_default(),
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
        assert_eq!(prev.as_deref(), Some("冬至"));
        assert_eq!(next.as_deref(), Some("小寒"));
        let (prev, next) = prev_next_jieqi(d(2025, 2, 2));
        assert_eq!(prev.as_deref(), Some("大寒"));
        assert_eq!(next.as_deref(), Some("立春"));
        // 2026-03-20 是春分当天（春分 22:45:59），00:00 时上一节气仍是惊蛰、下一节气为春分
        // （与 lunar_python Solar.fromYmd(2026,3,20).getLunar() 的 getPrevJieQi/getNextJieQi 一致）
        let (prev, next) = prev_next_jieqi(d(2026, 3, 20));
        assert_eq!(prev.as_deref(), Some("惊蛰"));
        assert_eq!(next.as_deref(), Some("春分"));
        // 2026-09-24：秋分在 2026-09-23 08:05，故上一节气为秋分、下一节气为寒露
        let (prev, next) = prev_next_jieqi(d(2026, 9, 24));
        assert_eq!(prev.as_deref(), Some("秋分"));
        assert_eq!(next.as_deref(), Some("寒露"));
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
    }

    #[test]
    fn wide_range_matches_oracle() {
        // 原手写年表只支持 1900~2100；tyme4rs 支持更宽范围，与 lunar_python 1.4.8 实测一致
        let v = daily(d(1800, 1, 1)).unwrap();
        assert_eq!(v["year_ganzhi"], "己未");
        assert_eq!(v["month_ganzhi"], "丙子");
        assert_eq!(v["day_ganzhi"], "庚寅");
        assert_eq!(v["lunar_year"], "一七九九");
        assert_eq!(v["lunar_month"], "腊");
        assert_eq!(v["lunar_day"], "初七");
        let v = daily(d(1899, 12, 31)).unwrap();
        assert_eq!(v["day_ganzhi"], "癸酉");
        assert_eq!(v["jianchu"], "收");
        assert_eq!(v["prev_jieqi"], "冬至");
        assert_eq!(v["next_jieqi"], "小寒");
        let v = daily(d(2101, 1, 1)).unwrap();
        assert_eq!(v["day_ganzhi"], "戊申");
        assert_eq!(v["lunar_year"], "二一〇〇");
        let v = daily(d(2200, 1, 1)).unwrap();
        assert_eq!(v["day_ganzhi"], "丁亥");
        assert_eq!(v["lunar_year"], "二一九九");
        assert_eq!(v["lunar_day"], "十五");
    }
}
