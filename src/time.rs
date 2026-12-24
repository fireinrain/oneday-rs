//! 北京时区时间工具（不依赖进程 TZ）。
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, TimeZone, Utc};

pub const CN_OFFSET_SECS: i32 = 8 * 3600;

pub fn cn_tz() -> FixedOffset {
    FixedOffset::east_opt(CN_OFFSET_SECS).expect("valid +08:00 offset")
}

pub fn now_cn() -> DateTime<FixedOffset> {
    Utc::now().with_timezone(&cn_tz())
}

pub fn today_ymd() -> String {
    now_cn().format("%Y%m%d").to_string()
}

pub fn fmt_ymd(d: &NaiveDate) -> String {
    d.format("%Y%m%d").to_string()
}

pub fn fmt_dash(d: &NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// 解析 YYYYMMDD
pub fn parse_ymd(s: &str) -> Option<NaiveDate> {
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y%m%d").ok()
}

/// 解析 YYYY-MM-DD（亦兼容 YYYYMMDD）
pub fn parse_date_loose(s: &str) -> Option<NaiveDate> {
    if s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) {
        return NaiveDate::parse_from_str(s, "%Y%m%d").ok();
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .or_else(|| DateTime::parse_from_rfc3339(s).ok().map(|d| d.date_naive()))
        .or_else(|| NaiveDate::parse_from_str(s, "%Y/%m/%d").ok())
}

pub fn add_days(s: &str, days: i64) -> String {
    match parse_ymd(s) {
        Some(d) => fmt_ymd(&(d + Duration::days(days))),
        None => s.to_string(),
    }
}

pub fn next_day(s: &str) -> String {
    add_days(s, 1)
}

pub fn prev_day(s: &str) -> String {
    add_days(s, -1)
}

/// 当前时间字符串 `YYYY-MM-DD HH:MM:SS`（东八区）
pub fn now_str() -> String {
    now_cn().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn expiry_str(days: i64) -> String {
    (now_cn() + Duration::days(days))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// Python `datetime.now().isoformat(timespec="seconds")` 的近似（东八区）
pub fn now_iso_secs() -> String {
    now_cn().format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// 时间戳（秒）→ 东八区 `YYYY-MM-DD HH:MM:SS`
pub fn ts_to_str(secs: i64) -> String {
    match cn_tz().timestamp_opt(secs, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => String::new(),
    }
}

pub fn year_of(s: &str) -> i32 {
    s.get(0..4).and_then(|x| x.parse().ok()).unwrap_or(0)
}

pub fn month_of(s: &str) -> u32 {
    s.get(4..6).and_then(|x| x.parse().ok()).unwrap_or(0)
}

pub fn day_of(s: &str) -> u32 {
    s.get(6..8).and_then(|x| x.parse().ok()).unwrap_or(0)
}

pub fn weekday_mon0(s: &str) -> Option<u32> {
    parse_ymd(s).map(|d| d.weekday().num_days_from_monday())
}

/// 某年某月的天数
pub fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let first_next = NaiveDate::from_ymd_opt(ny, nm, 1);
    match (NaiveDate::from_ymd_opt(year, month, 1), first_next) {
        (Some(a), Some(b)) => (b - a).num_days() as u32,
        _ => 30,
    }
}
