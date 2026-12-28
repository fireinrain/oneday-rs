//! 公历 → 农历转换与中文表示（Q-003：改用 `tyme4rs`，与 vendored `lunar_python 1.4.8` 对拍一致）。
//!
//! 历法计算全部由 `tyme4rs`（6tail/tyme4rs，MIT）提供，不再维护手写年表/节气表。
use chrono::{Datelike, NaiveDate};
use tyme4rs::tyme::solar::SolarDay;
use tyme4rs::tyme::Culture;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LunarDate {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub is_leap: bool,
}

fn to_solar_day(d: NaiveDate) -> Option<SolarDay> {
    SolarDay::new(d.year() as isize, d.month() as usize, d.day() as usize).ok()
}

/// 公历 → 农历（非法日期返回 None）。
pub fn solar_to_lunar(d: NaiveDate) -> Option<LunarDate> {
    let lunar_day = to_solar_day(d)?.get_lunar_day();
    let lunar_month = lunar_day.get_lunar_month();
    Some(LunarDate {
        year: lunar_month.get_year() as i32,
        month: lunar_month.get_month() as u32,
        day: lunar_day.get_day() as u32,
        is_leap: lunar_month.is_leap(),
    })
}

/// 农历日中文（tyme4rs `LunarDay::get_name()`，与源 `Lunar.getDayInChinese()` 一致）。
pub fn lunar_day_name(d: NaiveDate) -> Option<String> {
    Some(to_solar_day(d)?.get_lunar_day().get_name())
}

const YEAR_DIGITS: [&str; 10] = ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"];

/// 农历年中文（如 二〇二六），与源 `Lunar.getYearInChinese()` 一致。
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

/// 农历月中文（正/二/…/冬/腊；闰月加「闰」前缀）。
/// 与源 `Lunar.getMonthInChinese()`（`LunarUtil.MONTH`）一致（不带「月」字）。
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
        assert_eq!(lunar_day_name(d(2000, 1, 1)).unwrap(), "廿五");
        let l = solar_to_lunar(d(2026, 9, 24)).unwrap();
        assert_eq!(month_in_chinese(l.month, l.is_leap), "八");
        assert_eq!(lunar_day_name(d(2026, 9, 24)).unwrap(), "十四");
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
    fn wide_range_matches_oracle() {
        // tyme4rs 支持远宽于原 1900~2100 手写年表的年份，与 lunar_python 1.4.8 实测一致
        let l = solar_to_lunar(d(1899, 12, 31)).unwrap();
        assert_eq!((l.year, l.month, l.day, l.is_leap), (1899, 11, 29, false));
        let l = solar_to_lunar(d(1900, 1, 31)).unwrap();
        assert_eq!((l.year, l.month, l.day, l.is_leap), (1900, 1, 1, false));
        let l = solar_to_lunar(d(2101, 1, 1)).unwrap();
        assert_eq!((l.year, l.month, l.day, l.is_leap), (2100, 12, 2, false));
        let l = solar_to_lunar(d(2200, 1, 1)).unwrap();
        assert_eq!((l.year, l.month, l.day, l.is_leap), (2199, 11, 15, false));
        let l = solar_to_lunar(d(1800, 1, 1)).unwrap();
        assert_eq!((l.year, l.month, l.day, l.is_leap), (1799, 12, 7, false));
    }

    #[test]
    fn chinese_month_names() {
        assert_eq!(month_in_chinese(1, false), "正");
        assert_eq!(month_in_chinese(11, false), "冬");
        assert_eq!(month_in_chinese(12, false), "腊");
        assert_eq!(month_in_chinese(6, true), "闰六");
        assert_eq!(year_in_chinese(1900), "一九〇〇");
    }
}
