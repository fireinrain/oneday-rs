//! 公历 → 农历转换与中文表示（数据来自 `lunar_year_data`，由 lunar_python 1.4.8 生成）。
use chrono::{Datelike, NaiveDate};

use super::lunar_year_data::{LEAP_MONTH, MONTH_DAYS, NEW_YEAR, START_YEAR};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LunarDate {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub is_leap: bool,
}

fn parse_ymd(v: i32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(v / 10000, ((v / 100) % 100) as u32, (v % 100) as u32)
}

/// 公历 → 农历；超出 1900~2100 数据范围返回 None。
pub fn solar_to_lunar(d: NaiveDate) -> Option<LunarDate> {
    let ymd = d.year() * 10000 + d.month() as i32 * 100 + d.day() as i32;
    let mut idx = None;
    for (i, start) in NEW_YEAR.iter().enumerate() {
        let end = NEW_YEAR.get(i + 1).copied().unwrap_or(21010101);
        if ymd >= *start && ymd < end {
            idx = Some(i);
            break;
        }
    }
    let idx = idx?;
    let year = START_YEAR + idx as i32;
    let start = parse_ymd(NEW_YEAR[idx])?;
    let mut offset = (d - start).num_days();
    let leap = LEAP_MONTH[idx] as u32;
    let mut seq: Vec<(u32, bool)> = Vec::new();
    for m in 1..=12u32 {
        seq.push((m, false));
        if leap == m {
            seq.push((m, true));
        }
    }
    for (i, (month, is_leap)) in seq.iter().enumerate() {
        let len = MONTH_DAYS[idx][i] as i64;
        if offset < len {
            return Some(LunarDate {
                year,
                month: *month,
                day: (offset + 1) as u32,
                is_leap: *is_leap,
            });
        }
        offset -= len;
    }
    None
}

const YEAR_DIGITS: [&str; 10] = ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"];

/// 农历年中文（如 二〇二六）。
pub fn year_in_chinese(year: i32) -> String {
    year.to_string()
        .chars()
        .map(|c| {
            c.to_digit(10)
                .map(|d| YEAR_DIGITS[d as usize])
                .unwrap_or("")
        })
        .collect()
}

/// 农历月中文（正月/冬月/腊月；闰月加「闰」前缀）。
pub fn month_in_chinese(month: u32, is_leap: bool) -> String {
    let names = [
        "", "正", "二", "三", "四", "五", "六", "七", "八", "九", "十", "冬", "腊",
    ];
    let name = names.get(month as usize).copied().unwrap_or("");
    if is_leap {
        format!("闰{name}")
    } else {
        name.to_string()
    }
}

/// 农历日中文（初一…三十）。
pub fn day_in_chinese(day: u32) -> String {
    const DIGITS: [&str; 10] = ["", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    match day {
        1..=9 => format!("初{}", DIGITS[day as usize]),
        10 => "初十".to_string(),
        11..=19 => format!("十{}", DIGITS[day as usize % 10]),
        20 => "二十".to_string(),
        21..=29 => format!("廿{}", DIGITS[day as usize % 10]),
        30 => "三十".to_string(),
        _ => day.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, dd: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, dd).unwrap()
    }

    // oracle: lunar_python 1.4.8（getYearInChinese/getMonthInChinese/getDayInChinese）
    #[test]
    fn conversion_matches_oracle() {
        let cases = [
            (d(2000, 1, 1), 1999, 11, 25, false),
            (d(2025, 1, 29), 2025, 1, 1, false),
            (d(2026, 9, 24), 2026, 8, 14, false),
            (d(2026, 12, 24), 2026, 11, 16, false),
        ];
        for (solar, y, m, day, leap) in cases {
            let l = solar_to_lunar(solar).unwrap();
            assert_eq!(
                (l.year, l.month, l.day, l.is_leap),
                (y, m, day, leap),
                "{solar}"
            );
        }
        let l = solar_to_lunar(d(2000, 1, 1)).unwrap();
        assert_eq!(year_in_chinese(l.year), "一九九九");
        assert_eq!(month_in_chinese(l.month, l.is_leap), "冬");
        assert_eq!(day_in_chinese(l.day), "廿五");
        let l = solar_to_lunar(d(2026, 9, 24)).unwrap();
        assert_eq!(month_in_chinese(l.month, l.is_leap), "八");
        assert_eq!(day_in_chinese(l.day), "十四");
    }

    #[test]
    fn leap_month_roundtrip() {
        // 2025 年闰六月：在数据表覆盖范围内能找到闰月日
        let mut found = None;
        for day in 0..400 {
            let date = d(2025, 1, 1) + chrono::Duration::days(day);
            if let Some(l) = solar_to_lunar(date) {
                if l.is_leap {
                    found = Some((date, l));
                    break;
                }
            }
        }
        let (date, l) = found.expect("2025 应有闰月");
        assert_eq!(l.month, 6, "{date}");
        assert_eq!(month_in_chinese(l.month, true), "闰六");
    }

    #[test]
    fn out_of_range_is_none() {
        assert!(solar_to_lunar(d(1899, 12, 31)).is_none());
        assert!(solar_to_lunar(d(2101, 1, 1)).is_none());
    }

    #[test]
    fn chinese_day_names() {
        assert_eq!(day_in_chinese(1), "初一");
        assert_eq!(day_in_chinese(10), "初十");
        assert_eq!(day_in_chinese(16), "十六");
        assert_eq!(day_in_chinese(20), "二十");
        assert_eq!(day_in_chinese(25), "廿五");
        assert_eq!(day_in_chinese(30), "三十");
    }
}
