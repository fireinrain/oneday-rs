//! watch 模块：自选观察 / 曾涨停 / 可转债放量 / 美股 / 加密。
pub mod cb_fetcher;
pub mod cb_volume;
pub mod crypto;
pub mod quotes;
pub mod us_tickers;
pub mod usmarket;
pub mod watchlist;
pub mod zengzt;

pub use crate::modules::common::cached_ok;

/// 合并本模块全部子路由。
pub fn router() -> axum::Router<crate::state::AppState> {
    axum::Router::new()
        .merge(watchlist::router())
        .merge(zengzt::router())
        .merge(cb_volume::router())
        .merge(usmarket::router())
        .merge(crypto::router())
}

/// 当前市场状态：盘中=open / 午休=lunch / 收盘=closed（对齐 `watchlist._market_status`）。
pub fn market_status() -> &'static str {
    use chrono::{Datelike, Timelike};
    let now = crate::time::now_cn();
    let hm = now.hour() * 100 + now.minute();
    if now.weekday().num_days_from_monday() >= 5 {
        return "closed";
    }
    if (915..=1130).contains(&hm) || (1300..=1500).contains(&hm) {
        return "open";
    }
    if hm > 1130 && hm < 1300 {
        return "lunch";
    }
    "closed"
}
