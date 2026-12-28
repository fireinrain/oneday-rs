# 风险登记与待确认问题

> 需人工决策但**不阻塞独立模块迁移**的问题统一记录于此和 `migration/NEEDS_CONFIRMATION.md`；迁移期间采用默认保守方案，完成后再集中确认。

| ID | 风险 / 问题 | 影响范围 | 当前处置（迁移期间） | 需要谁确认 |
|---|---|---|---|---|
| R-001 | 同花顺 `thsdk` 为闭源原生 SDK（glibc），Rust 无等价库 | 历史涨停池回补、部分日K/行情、人气榜/异动 | 已改用 `hithink-finance-rs` 访问公开 Fuyao REST（API Key 鉴权）；缺 Key 走原 unavailable/503 降级；真实 Key 在线验收、行业映射缺失与异动字段适配差异记录 NEEDS_CONFIRMATION Q-002 | 项目负责人 / 运维 |
| R-002 | `lunar-python` 农历/节气/干支算法 | 玄学日历/预测/回测、策略 `xuanxue_wuxing` | 用纯 Rust 算法实现，以 Python 库输出为 oracle 做多日期 golden tests；无法复现处记录 | 项目负责人 |
| R-003 | 原 DB 层支持 MySQL/PostgreSQL 方言，Rust 当前仅启用 SQLite | `STOCK_DATABASE_URL` 非 SQLite 的部署 | 默认 SQLite 与生产一致；启动时遇到非 sqlite URL 明确报错；是否需多方言待确认 | 项目负责人 |
| R-004 | 原 compose 未启动 Redis；Rust 缓存按原协议接入 Redis 并降级 | 缓存加速与多实例共享 | 无 Redis 时与 Python 一样降级直查；部署时可选启用 Redis | 运维 |
| R-005 | 外部行情接口无 SLA/不稳定；测试环境数据可能过期 | 实时行情、热榜、资金流、国家队同步 | 保留重试上限、熔断、last_good 缓存与降级；契约测试对外部依赖做离线 fixture/记 NEEDS_CONFIRMATION | 项目负责人 |
| R-006 | Python 仅 `test_auction.py` 一个测试，无完整契约基线 | 全量接口 | 用真实 OpenAPI + 源码审计 + Python 服务作为 oracle 做对比测试（见 `migration/CONTRACT_TESTING.md`） | 迁移执行者 |
| R-007 | 422 参数校验错误文案与 FastAPI/Pydantic 不完全逐字一致 | 依赖精确错误文案的前端逻辑 | 状态码/信封/字段结构保持一致；文案差异记录，必要时按接口定制 | 项目负责人 |
| R-008 | 旧库跨版本升级缺列（原 `db.migrate()` 动态补列） | 极旧 `stock.db` 启动 | 现有 1.8GB 库 schema 已完整导出；如需支持旧库另补 ALTER 迁移 | 项目负责人 |
| R-009 | 原线程任务模型改为 tokio 任务；任务表仍进程内非持久化 | 任务重试/多实例 | 保持原契约与 2h TTL；不引入新队列（规范禁止擅自替换） | 项目负责人 |
| R-010 | 多实例同时启动调度器会双跑（原实现亦如此） | 定时任务幂等/重复抓取 | 与原实现保持单进程假设；多副本部署前需选主/开关 | 运维 |
| R-011 | `hq.so`/akshare 返回格式随上游变动 | 抓取解析 | 解析防御式处理并降级；差异记录 | 项目负责人 |
| R-012 | 公开路由写接口（hot_rank/capture 等）鉴权沿用原实现 | 安全性 | 不擅自改变权限（规范禁止更改认证逻辑）；记录 NEEDS_CONFIRMATION 供负责人评估 | 项目负责人 |
