//! 通达信日 K 备用数据源（基于 `rustdx-complete`，对齐 pytdx 协议）。
//!
//! 作为日线补抓的最后一道兜底：`腾讯 fqkline -> 同花顺 Fuyao（若配置 Key） -> 通达信 rustdx-complete`。
//! 通过阻塞 TCP 连接通达信行情服务器，调用统一包在 `spawn_blocking` + 外层超时内，避免卡住 tokio runtime。
//! 映射规则：`KlineData.vol` 单位为手，落库前 ×100 转为股（与全项目 `daily_kline.volume` 口径一致）；
//! `amount` 直接取元；盘前占位行（`vol == 0.0`）丢弃；日线原始不复权（与 `adjust=none` 口径一致）。
use std::time::Duration;

use chrono::NaiveDate;
use rustdx_complete::tcp::stock::Client;
use rustdx_complete::tcp::TcpConfig;
use serde_json::Value;

use crate::db::RowMap;

#[derive(Debug, Clone, Copy)]
pub struct TdxConfig {
    pub enabled: bool,
    /// 单次 socket/连接超时（秒）
    pub timeout_sec: u64,
    /// 断线自动重连重发次数（0 关闭）
    pub auto_reconnect: usize,
    /// 重试间隔（毫秒）
    pub retry_delay_ms: u64,
}

impl Default for TdxConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            timeout_sec: 5,
            auto_reconnect: 2,
            retry_delay_ms: 0,
        }
    }
}

impl TdxConfig {
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// 整体等待上限：默认故障转移预算为 3×timeout + 翻页请求时间，这里留足余量。
    pub fn overall_timeout(&self) -> Duration {
        Duration::from_secs((self.timeout_sec.max(1) * 8).max(20))
    }
}

/// 6 位代码 → 通达信市场：0=深市，1=沪市；北交所/非法代码返回 None。
pub fn market_for_code(code: &str) -> Option<u16> {
    let code = code.trim();
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if crate::codes::is_bj_code(code) {
        return None;
    }
    match code.as_bytes()[0] {
        b'6' | b'5' | b'9' => Some(1),
        b'0'..=b'3' => Some(0),
        _ => None,
    }
}

fn finite(v: f64) -> Option<f64> {
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

/// 纯映射：单根通达信日线 → `daily_kline` 行；盘前 `vol==0` 占位与非法值丢弃。
#[allow(clippy::too_many_arguments)]
pub fn map_kline_row(
    code: &str,
    date: u32,
    open: f64,
    close: f64,
    high: f64,
    low: f64,
    vol_hands: f64,
    amount: f64,
) -> Option<RowMap> {
    if vol_hands == 0.0 {
        return None;
    }
    if date == 0 || date < 19000101 {
        return None;
    }
    let (open, close, high, low, vol, amount) = (
        finite(open)?,
        finite(close)?,
        finite(high)?,
        finite(low)?,
        finite(vol_hands)?,
        finite(amount)?,
    );
    let mut m = RowMap::new();
    m.insert("code".into(), Value::from(code.trim()));
    m.insert("date".into(), Value::from(date.to_string()));
    m.insert("open".into(), Value::from(open));
    m.insert("close".into(), Value::from(close));
    m.insert("high".into(), Value::from(high));
    m.insert("low".into(), Value::from(low));
    // 手 → 股
    m.insert("volume".into(), Value::from(vol * 100.0));
    m.insert("amount".into(), Value::from(amount));
    m.insert("turnover".into(), Value::Null);
    Some(m)
}

fn ymd_u32(d: NaiveDate) -> u32 {
    d.format("%Y%m%d").to_string().parse::<u32>().unwrap_or(0)
}

/// 拉取 A 股日线（不复权原始价），失败返回可读错误字符串。
pub async fn fetch_kline_tdx(
    cfg: &TdxConfig,
    code: &str,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<RowMap>, String> {
    if !cfg.enabled {
        return Err("通达信备用数据源已禁用".into());
    }
    let Some(market) = market_for_code(code) else {
        return Err(format!("通达信备用源不支持该代码: {code}"));
    };
    if end < start {
        return Ok(Vec::new());
    }
    let timeout_sec = cfg.timeout_sec.clamp(1, 60);
    let auto_reconnect = cfg.auto_reconnect.min(10);
    let retry_delay_ms = cfg.retry_delay_ms.min(5000);
    let begin = ymd_u32(start);
    let finish = ymd_u32(end);
    let code_owned = code.trim().to_string();
    let overall = cfg.overall_timeout();
    let handle = tokio::task::spawn_blocking(move || -> Result<Vec<RowMap>, String> {
        let tcp_cfg = TcpConfig {
            timeout: Duration::from_secs(timeout_sec),
            auto_reconnect,
            retry_delay_ms,
            ..Default::default()
        };
        let mut client =
            Client::with_config(&tcp_cfg).map_err(|e| format!("通达信连接初始化失败: {e}"))?;
        let klines = client
            .k(market, &code_owned, Some(begin), Some(finish))
            .map_err(|e| format!("通达信日K获取失败: {e}"))?;
        let mut rows: Vec<RowMap> = Vec::new();
        for k in &klines {
            if let Some(row) = map_kline_row(
                &code_owned,
                k.dt.to_u32(),
                k.open,
                k.close,
                k.high,
                k.low,
                k.vol,
                k.amount,
            ) {
                rows.push(row);
            }
        }
        rows.sort_by(|a, b| {
            let da = a.get("date").and_then(Value::as_str).unwrap_or("");
            let db = b.get("date").and_then(Value::as_str).unwrap_or("");
            da.cmp(db)
        });
        Ok(rows)
    });

    match tokio::time::timeout(overall, handle).await {
        Ok(Ok(Ok(rows))) => Ok(rows),
        Ok(Ok(Err(e))) => Err(e),
        Ok(Err(e)) => Err(format!("通达信异步任务异常: {e}")),
        Err(_) => Err(format!("通达信请求超时（>{:?}）", overall)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn market_mapping_rejects_bj_and_invalid_codes() {
        assert_eq!(market_for_code("600000"), Some(1));
        assert_eq!(market_for_code("510300"), Some(1));
        assert_eq!(market_for_code("900901"), Some(1));
        assert_eq!(market_for_code("000001"), Some(0));
        assert_eq!(market_for_code("300750"), Some(0));
        assert_eq!(market_for_code("159915"), Some(0));
        assert_eq!(market_for_code("830799"), None);
        assert_eq!(market_for_code("920001"), None);
        assert_eq!(market_for_code("60000"), None);
        assert_eq!(market_for_code("60000A"), None);
    }

    #[test]
    fn kline_row_mapping_converts_units_and_filters_placeholder() {
        let row =
            map_kline_row("600000", 20261228, 10.0, 10.5, 10.6, 9.9, 1234.5, 5678901.0).unwrap();
        assert_eq!(row["code"], "600000");
        assert_eq!(row["date"], "20261228");
        assert_eq!(row["open"], 10.0);
        assert_eq!(row["close"], 10.5);
        assert_eq!(row["volume"], 123450.0);
        assert_eq!(row["amount"], 5678901.0);
        assert!(row["turnover"].is_null());
        // 盘前占位 vol==0 过滤
        assert!(map_kline_row("600000", 20261229, 10.5, 10.5, 10.5, 10.5, 0.0, 0.0).is_none());
        // NaN / 非法日期过滤
        assert!(map_kline_row("600000", 20261229, f64::NAN, 10.5, 10.5, 10.5, 1.0, 1.0).is_none());
        assert!(map_kline_row("600000", 0, 10.0, 10.0, 10.0, 10.0, 1.0, 1.0).is_none());
    }

    #[test]
    fn config_defaults_and_timeout_are_sane() {
        let cfg = TdxConfig::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.timeout_sec, 5);
        assert_eq!(cfg.auto_reconnect, 2);
        assert_eq!(cfg.overall_timeout(), Duration::from_secs(40));
        assert!(!cfg.with_enabled(false).enabled);
    }

    #[tokio::test]
    async fn disabled_or_invalid_code_fails_fast_without_network() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let disabled = TdxConfig::default().with_enabled(false);
        let err = fetch_kline_tdx(&disabled, "600000", start, end)
            .await
            .unwrap_err();
        assert!(err.contains("已禁用"));
        let err = fetch_kline_tdx(&TdxConfig::default(), "830799", start, end)
            .await
            .unwrap_err();
        assert!(err.contains("不支持该代码"));
    }
}
