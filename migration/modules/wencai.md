# wencai（问财）

- 对齐源：`app/wencai.py`、`app/routers/wencai.py`、`app/data/wencai_store.py`。
- 已实现 11 条路由：查询、收藏增删查、策略订阅增删改查、手动运行、运行详情。
- 已实现：参数归一化与校验文案、Python `json.dumps(sort_keys=True, ensure_ascii=False)` 兼容的 Redis 缓存 key、half-away-from-zero 统计舍入、复权收益计算、订阅到期调度循环。
- 上游：直接实现问财 `get-robot-data` + `getDataList` 协议与 hexin-v token；配置读取环境变量 `WENCAI_COOKIE`、`WENCAI_PROXY_URL`、`WENCAI_TIMEOUT_SEC`、`WENCAI_MIN_INTERVAL_MS`、`WENCAI_MAX_RETRIES`。
- 数据库：SQLite/MySQL/PostgreSQL 三套 schema 已新增 `wencai_favorite`、`wencai_subscription`、`wencai_subscription_run`、`wencai_subscription_pick`，`SCHEMA_VERSION=3`。
- 待验证：真实问财 Cookie/风控环境下的上游分页/多组件返回与列元数据尚未实测；状态标 `IMPLEMENTED`。


## 2026-12-28 最新 Python `bd971dc0` 对齐
- 上游查询结果按股票代码过滤北交所并按 Python 规则扣减 `row_count`；`_picks_from_rows` 跳过 BJ；`save_run`、`latest_kline_many` 过滤 BJ。
- 配置支持 `[wencai]` 与 `WENCAI_*` 环境变量（cookie/proxy/timeout/min_interval/max_retries），由 `AppState` 启动注入。
