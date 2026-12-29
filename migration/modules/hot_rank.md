# hot_rank 模块迁移记录（全网热榜 / 指数行情 / 市场情绪）

## 覆盖 API（10 条，全部公开）
热榜 7：`GET /api/hot-rank/{live,intraday,snapshots,history,trend,evolution}`、`POST /api/hot-rank/capture`；
指数 2：`GET /api/indices/{minute,kline}`；情绪 1：`GET /api/sentiment/index`。

## 实现
- `rank.rs`：三平台抓取（同花顺 `dq.10jqka.com.cn`、东财人气榜 POST、淘股吧 `getNoticeStock`）+ 腾讯行情补价/名称；
  25 分钟对齐的快照戳；`capture_snapshot` 幂等落库。
- `store.rs`：hot_rank_snapshot 的 upsert、时间列表、区间、轨迹、上一档时间与按天清理。
- `mod.rs`：热榜路由 + 名称缓存 5 分钟 + 装饰字段（`prev_rank`/`rank_delta`）；缓存 ns `api:hot_rank`
  （live 60s、intraday 60s），kwargs 与源形参一致。
- `indices.rs`：腾讯分钟线（价格 + 相对昨收涨跌幅，4 大指数）与前复权日K；缓存 5s / 3600s。
- `sentiment.rs`：AShareHub 公开页 `mo-data` 内嵌 JSON 的正则提取与 `sent_idx` 解析；
  Redis key 与源 `_make_key("api","sentiment/index",{})` 完全一致（TTL 600），失败回退旧缓存并标 `stale`。

## 缓存
见上；Redis 不可用时降级直查（情绪指数仍返回实时抓取结果）。

## 调度/集成导出
- `rank::{snapshot_ts, fetch_all, capture_snapshot}` 供热榜调度循环使用（25 分钟一档）。
- `store::prune(keep_days, dry_run)` 对应每日热榜清理。
- `indices` 的指数代码/市场映射常量供前端弹窗定位。

## 测试
- `cargo test hot_rank`：10 个单元测试通过（淘股吧符号、25 分钟对齐、来源标签、指数 symbol、浮点占位、
  情绪页解析/异常、缓存 key 与 Python `_make_key` 一致、上一档映射、rank_delta）。
- 冒烟（隔离 DB 副本 + 真实外网）：
  - `/snapshots` 返回历史档；`/history` 最新档三平台各 12 行（`prev_rank`/`rank_delta` 正确）；
  - `/evolution?source=ths&hours=24` → 24 档、16 只股票；
  - `/live?limit=2` → 三平台实时抓取（2.7s，`from_db=false`），带上一档名次差；
  - `/capture?limit=1` → 三平台各 1 行入库；`limit=0` → 422；
  - `/intraday?code=600519` 分时；缺 code → 400；
  - `/indices/minute` 4 大指数各 242 点；`/indices/kline?days=30` 30 根；
  - `/sentiment/index` → AShareHub 真实序列（as_of 2026-12-23）。

## oracle 对拍（4 个端点，0 差异）
同一 DB 副本比较 Rust HTTP 与 Python 路由函数：
`/api/hot-rank/snapshots` ↔ `snapshots()`、`/history`（默认最新档）↔ `history("")`、
`/evolution?source=ths&hours=12` ↔ `evolution(...)`、`/trend?code=600839&source=ths&days=7` ↔ `trend(...)`。
全字段比对 **diffs = 0**。

## HTTP 全字段对拍（2026-12-24）
同一 DB 副本上比较 Python FastAPI TestClient 与 Rust axum HTTP 输出（携带管理员令牌）：
`/api/hot-rank/snapshots`、`/history`、`/trend?days=7`、`/evolution?hours=24`、`/live`、`/intraday`（缺 code 400）、
`/api/indices/minute`、`/api/indices/kline?code=000001&days=30`、`/api/sentiment/index` 全字段 **0 差异**。
- 全仓舍入统一为 `common::py_round`（Python 银行家舍入）。
- `/api/indices/kline` 上游失败（502）时 Rust 保持与源一致的业务前缀「指数日K暂不可用：」；
  底层 reqwest 错误文本已按 Q-014 统一（`error::format_reqwest_error` / `requests_http_error`，设计见 `migration/ERROR_CODES.md`）。
- 非法 `days=5` 状态码同为 422，校验文案不同（Q-004）。

## 差异 / 待确认
- 源中 `ensure_fitted_snapshots`/`fill_fitted_if_empty` 是未被调用的兜底工具，未迁移。
- 外部行情源的瞬时数据（实时/分时）在两次请求间可能变化；上游错误文案已按 Q-014 统一。

## 2026-12-29 性能优化
- 股票名称缓存改为 `Arc<HashMap>`，调用方不再克隆全量 5230 只名称；前一时段快照一次 `range(..., None)` 查询后按 source 分组，避免每 source 额外 SQL 与 RowMap clone。
- `store` 读路径 SQL 层过滤北交所；`/api/hot-rank/snapshots` 与 `/api/hot-rank/history` 按数据签名进程内缓存响应 Bytes（5s/10s）；`build_live` 共享优化后的 helper。
