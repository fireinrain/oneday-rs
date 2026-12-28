//! 问财选股：上游查询 + 收藏 + 策略订阅（对齐 Python `app/wencai.py` / `routers/wencai.py`）。
pub mod routes;
pub mod service;
pub mod store;
pub mod upstream;

pub use routes::router;
