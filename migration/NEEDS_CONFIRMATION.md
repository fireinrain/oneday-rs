# NEEDS_CONFIRMATION（待人工确认问题汇总）

> 规范要求：无法决定的业务/技术问题不猜测、不阻塞其它独立工作，先记录，迁移完成后再集中处理。
> 各模块迁移时可在本文件追加；统一在迁移收尾阶段由项目负责人确认。

| ID | 模块/范围 | 问题 | 迁移期默认处置 | 状态 |
|---|---|---|---|---|
| Q-001 | 数据库方言 | 原代码设计支持 MySQL/PostgreSQL（`STOCK_DATABASE_URL`），Rust 是否必须支持？当前仅 SQLite。 | 默认 SQLite（与生产 compose 一致），非 sqlite URL 启动时报清晰错误。 | OPEN |
| Q-002 | 同花顺数据源 | 原项目使用闭源 thsdk 原生库；Rust 无等价 SDK。是否接受用直连 HTTP / 其它公开源复刻？若某些历史数据无法获得如何降级？ | 直连 HTTP 复刻 + 原降级链；数据源差异记录在模块说明。 | OPEN |
| Q-003 | 农历/玄学 | 原项目用 vendored lunar-python 1.4.8；Rust 重写算法是否以 Python 输出为唯一 oracle？`lunar-python` 是否有许可约束需确认？ | 已纯 Rust 重写并以 vendored lunar_python 1.4.8 输出做 golden tests（1900~2100 逐日全字段对比 0 差异）；`lunar-python` 许可约束仍需确认。 | OPEN |
| Q-004 | 参数校验文案 | FastAPI/Pydantic 422 message 文案与 Rust 提取器不完全一致，是否要求逐字一致？ | 已按 Pydantic v2 文案对齐：基于 openapi.json 自动生成 189 个非法入参用例，Python TestClient vs Rust axum **189/189 0 差异**（`TOTAL cases=189 same=189 diff=0`）。 | CLOSED |
| Q-005 | 新增运维探针 | 按迁移规范新增 `/health/live`、`/health/ready`，是否可保留在最终生产？ | 保留（不影响原 `/api/health`）。 | OPEN |
| Q-006 | 请求限制 | 新增 16MiB body 上限与 300s 单请求超时，原 FastAPI 无显式限制；是否可能影响某些大导入/长请求？ | 采用 16MiB/300s；如存在更大请求再调整。 | OPEN |
| Q-007 | 原实现公开写接口 | `hot_rank` 等模块部分写/触发抓取接口原 main 未挂权限依赖；是否保持原样（兼容优先）还是补权限？ | 源最新提交 `a9589fc8` 已加全站登录门禁（`/api/*` 除白名单外均需登录），Rust 已同步；路由级权限点保持与原实现一致。 | OPEN |
| Q-008 | 数据库迁移 | 原 `db.migrate()` 会为极旧库动态补列；当前只导出最新 schema 幂等 DDL。是否需支持旧版本库升级？ | 支持当前 1.8GB 存量库；极旧库兼容后续确认。 | OPEN |
| Q-009 | 多实例调度 | 原调度器无线程/分布式锁，多副本会重复执行；Rust 是否仍单实例部署？ | 保持单实例语义（与原一致），文档注明。 | OPEN |
| Q-010 | 外部源契约测试 | 外部行情接口在测试时可能不可达/数据变化，契约测试是否允许离线 fixture + 记差异？ | 允许，外部数据实时性差异单列，不影响接口契约。 | OPEN |
| Q-011 | xuanxue 非法入参 | `GET /api/xuanxue/calendar/month?month=2026-12`：Python 未捕获 `ValueError` 返回 500「服务器内部错误」。 | 已按行为 oracle 对齐：Rust 同样返回 500；缺失 `month` 返回 422 `month: Field required`。是否要保留源 bug 待确认。 | OPEN |
| Q-012 | xuanxue 涨停家数 | Python `app/routers/xuanxue.py::xuanxue_calendar_month` 中 `zt_dates = {r["date"]: zt_dates.get(r["date"], 0) + 1 for r in pool}` 的字典推导式读取的是推导开始前的空 dict，导致每个有涨停池数据的日期 `zt_count` 恒为 1（而非真实家数）。 | **用户确认「同步修复两端」**：Python 改为显式累加，Rust 同步为真实计数。对拍 `month=202612` 0 差异（20261201=65、20261202=85、20261203=88、20261204=37、20261205=0，合计 720，14 个非零日）。 | CLOSED |
| Q-013 | OpenAPI 文档 | 新提交 `a9589fc8` 的公开白名单含 `/api/docs`、`/api/openapi.json`（FastAPI 内置）；Rust 侧原先未实现文档端点。 | 已实现：`/api/docs` 返回与源一致的 Swagger UI HTML，`/api/openapi.json` 返回由源 `app.openapi()` 导出的 JSON（`src/modules/system.rs`、`src/modules/swagger_ui.html`、`migration/audit/openapi.json`）。 | CLOSED |
| Q-014 | 外部 HTTP 错误文案 | 上游失败时 Rust reqwest 的底层错误文本与 Python requests 不同（如 `HTTP status server error (501 Not Implemented) for url (...)` vs `501 Server Error: Not Implemented for url: ...`），状态码与业务前缀已对齐。 | **已记录为已知非业务差异**：`/api/indices/kline` 已改为 requests 风格 `{status} {Client|Server} Error: {reason} for url: {url}`（有单测）；其它模块仅在外部上游失败时底层错误文本可能不同，HTTP 状态码、业务前缀和统一信封一致。如需逐字一致需逐模块统一替换上游错误构造点。 | KNOWN DIFF |
| Q-015 | nationaltm 历史成本 | Python `nationaltm/history_trace.py` 的 `_fetch_history_holders` 返回东财原始行（键为 `END_DATE`/`HOLD_NUM`），但 `_calc_single_holder` 读取 `end_date`/`hold_amount`（小写）；`run_history_trace`/`run_repair` 直接把原始行传入，导致 `history-trace` 与 `repair` 恒返回 `processed=0`/`fixed=0`，`nt_history_cost` 永远为空。 | **用户确认「同步修复两端」**：Python `_fetch_history_holders` 统一标准化为 `END_DATE→end_date(YYYYMMDD)`、`HOLD_NUM/10000→hold_amount(万股)`；Rust `api_row_to_rowmap` 同样标准化。小库 + 真实东财 API 对拍：`history-trace` 返回 `processed=1`、`repair` 返回 `fixed=1/targets=1`，`nt_history_cost` 两边均为 `{hist_cost:10.21, total_invest:395367.84, total_shares:38717.47, first_buy_date:"20200930"}`，**6 步 0 差异**。 | CLOSED |
