//! 组合模拟：对股票与场内基金做一篮子持仓跟踪。
//!
//! 含佣金（万2.5 双向）与印花税（0.05% 单边、仅股票），输出持仓浮动盈亏、
//! 已实现盈亏、净值曲线、最大回撤、仓位权重等组合级指标。
pub mod routes;
pub mod service;
pub mod store;

pub fn router() -> axum::Router<crate::state::AppState> {
    routes::router()
}
