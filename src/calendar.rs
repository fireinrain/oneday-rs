//! 交易日历抓取（对齐原 `app/data/fetcher.py::_fetch_and_save_calendar_year`）。
//!
//! 数据源：新浪财经 `https://finance.sina.com.cn/realstock/company/klc_td_sh.txt`，
//! 返回 `var datelist="....";` 形式的自定义编码串，需经原 JS `hk_js_decode`
//! 解码。此处按日历数据实际命中的分支（`_139` → `R()`）纯 Rust 重写。
use chrono::{Duration, NaiveDate};

use crate::error::AppResult;
use crate::state::AppState;
use crate::store;

const SINA_CAL_URL: &str = "https://finance.sina.com.cn/realstock/company/klc_td_sh.txt";
const BASE_OFFSET_DAYS: i64 = 7657; // 1970-01-01 + 7657 天 = 1990-12-19
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

struct BitReader {
    vals: Vec<i32>,
    n: usize,
    e: usize,
    o: usize,
}

impl BitReader {
    fn new(text: &str) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let vals: Vec<i32> = chars
            .iter()
            .map(|ch| {
                ALPHABET
                    .iter()
                    .position(|b| *b as char == *ch)
                    .map(|i| i as i32)
                    .unwrap_or(-1)
            })
            .collect();
        let n = chars.len();
        Self {
            vals,
            n,
            e: 0,
            o: 0,
        }
    }

    /// 读 1 bit（对齐 JS `y`）。
    fn y(&mut self) -> bool {
        if self.e >= self.n {
            return false;
        }
        let t = self.vals[self.e] & (1 << self.o);
        self.o += 1;
        if self.o >= 6 {
            self.o -= 6;
            self.e += 1;
        }
        t != 0
    }

    /// 变长整数（对齐 JS `N`）：首位为符号/模式位，后续 1 的个数决定量级。
    fn n_val(&mut self) -> i64 {
        let t = self.y() as i64;
        let mut e = 1i64;
        loop {
            if !self.y() {
                return e * (2 * t - 1);
            }
            e += 1;
        }
    }

    /// 读一组位域（对齐 JS `w(t, r, a)`）。
    /// `r[i]` 为符号位标志，`a[i]` 为组合标志（true 时保留二元组）。
    fn w(&mut self, widths: &[usize], sign: &[bool], keep_pair: &[bool]) -> Vec<i64> {
        let mut out: Vec<i64> = Vec::with_capacity(widths.len());
        for (s, &w0) in widths.iter().enumerate() {
            let mut u: i64 = 0;
            if w0 != 0 {
                if self.e >= self.n {
                    return out;
                }
                if w0 <= 30 {
                    let mut c = w0 as i64;
                    while c > 0 {
                        let h = std::cmp::min(6 - self.o, c as usize);
                        let mask = (1i64 << h) - 1;
                        let bits = (self.vals[self.e] as i64 >> self.o) & mask;
                        u |= bits << (w0 as i64 - c);
                        self.o += h;
                        if self.o >= 6 {
                            self.o -= 6;
                            self.e += 1;
                        }
                        c -= h as i64;
                    }
                    if sign.get(s).copied().unwrap_or(false) && u >= (1i64 << (w0 - 1)) {
                        u -= 1i64 << w0;
                    }
                } else {
                    let sub_sign = [false, sign.get(s).copied().unwrap_or(false)];
                    let sub = self.w(&[30, w0 - 30], &sub_sign, &[false, false]);
                    if keep_pair.get(s).copied().unwrap_or(false) {
                        // 源逻辑保留数组（调用方不期望）
                        u = sub.first().copied().unwrap_or(0);
                    } else {
                        let a = sub.first().copied().unwrap_or(0);
                        let b = sub.get(1).copied().unwrap_or(0);
                        u = a + b * (1i64 << 30);
                    }
                }
            }
            out.push(u);
        }
        out
    }

    /// 推进 `t` 个交易日并返回对应日期（对齐 JS `S(t)`）。
    fn advance(d_off: &mut i64, t: i64) -> NaiveDate {
        for _ in 0..t {
            *d_off += 1;
            let n = d_off.rem_euclid(7);
            if n == 3 || n == 4 {
                *d_off += 5 - n;
            }
        }
        // 1970-01-01 + (7657 + d_off) 天 = 1990-12-19 + d_off 天
        NaiveDate::from_ymd_opt(1970, 1, 1)
            .map(|b| b + Duration::days(BASE_OFFSET_DAYS + *d_off))
            .unwrap_or_else(|| NaiveDate::from_ymd_opt(1990, 12, 19).unwrap())
    }
}

/// 解码新浪交易日历编码串（传入已去掉 `var datelist="` 与 `";` 的内容）。
/// 返回升序 `YYYYMMDD` 列表。
pub fn decode_sina_trade_dates(encoded: &str) -> Vec<String> {
    let mut rd = BitReader::new(encoded);
    // u = w([12, 6]); s = 63 ^ u[1]
    let u = rd.w(&[12, 6], &[], &[]);
    if u.len() < 2 {
        return Vec::new();
    }
    let s = 63 ^ u[1];
    // 源按 "_" + u[0] 分发表；新浪交易日历固定走 _139 → R()
    if u[0] != 139 {
        return Vec::new();
    }
    // R()
    let mut out: Vec<String> = Vec::new();
    if s > 1 {
        return out;
    }
    let mut l = 0i64;
    let mut n: i64 = -1;
    let first = rd.w(&[18], &[], &[]);
    let mut d_off = first.first().copied().unwrap_or(1) - 1;
    let end = rd.w(&[18], &[], &[]).first().copied().unwrap_or(0);
    let mut started = false;
    while d_off < end {
        let date = BitReader::advance(&mut d_off, 1);
        if n <= 0 {
            if rd.y() {
                l += rd.n_val();
            }
            let wl = (3 * l).max(0) as usize;
            n = rd.w(&[wl], &[false], &[]).first().copied().unwrap_or(0) + 1;
            if !started {
                started = true;
                out.push(date.format("%Y%m%d").to_string());
                n -= 1;
            }
        } else {
            out.push(date.format("%Y%m%d").to_string());
        }
        n -= 1;
    }
    out
}

/// 从新浪响应文本中取出编码串（对齐 `r.text.split("=")[1].split(";")[0].replace('"', "")`）。
pub fn extract_sina_payload(text: &str) -> String {
    text.split('=')
        .nth(1)
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .replace('"', "")
}

/// 拉取并保存某年交易日历（对齐 `fetcher._fetch_and_save_calendar_year`）。
pub async fn fetch_and_save_calendar_year(state: &AppState, year: i32) -> AppResult<()> {
    let resp = state
        .http
        .get(SINA_CAL_URL)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?;
    let text = resp.text().await?;
    let payload = extract_sina_payload(&text);
    if payload.is_empty() {
        return Ok(());
    }
    let mut all = decode_sina_trade_dates(&payload);
    // 与 akshare `tool_trade_date_hist_sina` 一致：新浪返回缺失 1992-05-04（该日为交易日），补上并排序
    if !all.iter().any(|d| d == "19920504") {
        all.push("19920504".to_string());
    }
    all.sort();
    let year_str = year.to_string();
    let dates: Vec<String> = all
        .into_iter()
        .filter(|d| d.starts_with(&year_str))
        .collect();
    if dates.is_empty() {
        return Ok(());
    }
    let set: std::collections::HashSet<&String> = dates.iter().collect();
    store::save_trade_calendar(&state.db, &dates, 1).await?;
    let mut non_trading: Vec<String> = Vec::new();
    let mut cur = NaiveDate::from_ymd_opt(year, 1, 1)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2000, 1, 1).unwrap());
    let end = NaiveDate::from_ymd_opt(year, 12, 31).unwrap_or(cur);
    while cur <= end {
        let s = cur.format("%Y%m%d").to_string();
        if !set.contains(&s) {
            non_trading.push(s);
        }
        cur += Duration::days(1);
    }
    if !non_trading.is_empty() {
        store::save_trade_calendar(&state.db, &non_trading, 0).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_payload_matches_split() {
        let text = "var datelist=\"AAAA\";";
        assert_eq!(extract_sina_payload(text), "AAAA");
        assert_eq!(extract_sina_payload(""), "");
    }

    #[test]
    fn advance_skips_weekends() {
        // 1990-12-19（周三）为基准：+1=12-20，+2=12-21，+3=12-24（跳过周六日）
        let mut off = 0i64;
        assert_eq!(
            BitReader::advance(&mut off, 1).format("%Y%m%d").to_string(),
            "19901220"
        );
        assert_eq!(
            BitReader::advance(&mut off, 1).format("%Y%m%d").to_string(),
            "19901221"
        );
        assert_eq!(
            BitReader::advance(&mut off, 1).format("%Y%m%d").to_string(),
            "19901224"
        );
    }

    #[test]
    fn decode_empty_is_empty() {
        assert!(decode_sina_trade_dates("").is_empty());
    }
}
