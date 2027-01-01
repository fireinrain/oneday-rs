# wencai（问财）

- 对齐源：`app/wencai.py`、`app/routers/wencai.py`、`app/data/wencai_store.py`。
- 已实现 11 条路由：查询、收藏增删查、策略订阅增删改查、手动运行、运行详情。
- 已实现：参数归一化与校验文案、Python `json.dumps(sort_keys=True, ensure_ascii=False)` 兼容的 Redis 缓存 key、half-away-from-zero 统计舍入、复权收益计算、订阅到期调度循环。
- 上游：**使用 `wencai-rs 0.1.2`（MIT）** 替代自实现 pywencai 协议；`src/modules/wencai/upstream.rs` 仅保留配置→`wencai_rs::Options`、`Client` 缓存（按 base_url/cookie/proxy/timeout/限流/重试指纹复用会话）、`wencai_rs::Result`→`UpstreamData` 与错误码文案映射。旧 hexin-v 编解码、预热/robot/dataList 请求与页面解析代码已全部删除。
- 配置：`[wencai]` / 环境变量 `WENCAI_COOKIE`、`WENCAI_PROXY_URL`、`WENCAI_TIMEOUT_SEC`、`WENCAI_MIN_INTERVAL_MS`、`WENCAI_MAX_RETRIES`（由 `AppState` 启动注入）；新增 `WENCAI_BASE_URL` 仅用于网关/本地 mock（默认 `https://www.iwencai.com`，HTTP 自动启用 crate `allow_http`）。`socks5h://` 代理自动兼容归一为 crate 支持的 `socks5://`。
- 错误映射：`NoComponents` → 502「问财没有返回可识别的结果…」；403/AntiBot → 429「问财拒绝了本次请求…」；401 → 429 要求配置有效 Cookie；429 → 429 访问过于频繁；业务 `status_code=` → 422 问财无法处理该问句；其它 HTTP 5xx → 502 HTTP n；`NoRows` → 空结果（rows=[]、total=None，正常 200）。
- 数据库：SQLite/MySQL/PostgreSQL 三套 schema 已新增 `wencai_favorite`、`wencai_subscription`、`wencai_subscription_run`、`wencai_subscription_pick`，`SCHEMA_VERSION=3`。

## 2026-12-28 最新 Python `bd971dc0` 对齐
- 上游查询结果按股票代码过滤北交所并按 Python 规则扣减 `row_count`；`_picks_from_rows` 跳过 BJ；`save_run`、`latest_kline_many` 过滤 BJ。
- 配置支持 `[wencai]` 与 `WENCAI_*` 环境变量（cookie/proxy/timeout/min_interval/max_retries），由 `AppState` 启动注入。

## 2026-12-29 wencai-rs 替换与真实在线验收（Q-017/Q-023）
- 移除自实现协议后，离线测试改为 axum mock（`wencai-rs` 三个端点 `/screener`、`/unifiedwap/unified-wap/v2/result/get-robot-data`、`/gateway/urp/v7/landing/getDataList`）：
  - `wencai_rs_mock_query_maps_result_and_empty_rows`：列元数据 `column_order`（股票代码/最新价/股票简称）、`total=Some(1)`、rows 值、缓存 Client 复用、空 datas → 空结果；
  - `upstream_403_maps_to_antibot_without_retry`：403 不重试直接映射 429；
  - `error_text_mapping_matches_source_rules`：6 类错误文案规则。
- 真实上游在线验收（本机外网、无 `WENCAI_COOKIE` 匿名访问，2026-12-29）：
  - 真实 `wencai-rs` 查询「主板且非ST」：`row_count=3053`, `rows=3`, `pages_fetched=1`；「市盈率小于10」：`row_count=1717`；「股价大于1000元」：`row_count=1`。
  - 启动 Rust 真实服务（临时 SQLite）逐一调用 11 条路由全部成功：`/query`（5 rows / 3053 count / 9 cols）、`/favorites` GET/POST/DELETE、`/subscriptions` GET/POST/PUT/GET detail/POST run/GET run detail/DELETE；订阅运行成功 `status=success, picked_count=1, row_count=1`。
  - 注：无有效 `WENCAI_COOKIE` 时高频/受限问句仍可能触发风控；匿名成功不代表可无限频刷，保留限流、重试上限与 403 不重试。

## 2027-01-01 单租户全局收藏/订阅（去 user_id）

- 对齐 Python `7500f64f`：`wencai_favorite` / `wencai_subscription` 删除 `user_id` 列、`idx_wencai_favorite_user` 索引，唯一约束改为 `UNIQUE(question_hash)`；三套 schema（SQLite/MySQL/PostgreSQL）同步。
- `store.rs` / `service.rs` / `routes.rs` 去掉按用户过滤、读写 `user_id` 及订阅归属检查；收藏/订阅全站共用，按 `question_hash` 全局去重；重复订阅 409 文案统一为「该问句已存在策略订阅，可在策略订阅列表中查看或暂停」；收藏/订阅上限常量改为 `MAX_FAVORITES(200)` / `MAX_SUBSCRIPTIONS(50)`。
- `/api/wencai/*` 路径、返回结构与 `pick:run` 权限校验保持不变。
- 因数据库尚未上线，按用户要求**不实现**自动迁移/自动删除旧列旧索引代码；旧库需重建后再使用新 schema。
- 新增 store 单测覆盖三套 schema 无 `idx_wencai_favorite_user`/旧复合唯一约束，以及收藏/订阅按 `question_hash` 全局唯一 CRUD。
