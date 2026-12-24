# 数据库与缓存审计

## 数据库
- 类型：SQLite 3（`data/stock.db`，1.8GB）；`STOCK_DATABASE_URL` 设计上可切 MySQL/PostgreSQL，当前 compose/Docker 仅 SQLite。
- 表（48）：`auth_session, backtest_runs, bank_rsi_daily, break_pool, call_auction_snapshot, cb_volume_pool, cls_industry_board_snapshot, daily_kline, diary, ff_amount_top, ff_cyb_weight, game_bar, game_session, game_step, game_trade, hot_rank_snapshot, kline_year_code_cnt, kline_year_stat, limit_down_pool, limit_up_pool, market_amount, market_snapshot, meta, nt_corporate_actions, nt_history_cost, nt_market_data, nt_positions_analysis, nt_shareholders, nt_stock_basic, nt_stock_fundamentals, pick_perf_snapshot, portfolio, portfolio_nav, portfolio_position, portfolio_trade, sector_fund_flow, sector_fund_flow_cls, stock_industry, stock_list, strategy_pick_perf, track_daily, track_pool, trade_calendar, users, watchlist, watchlist_group, watchlist_group_item, yesterday_zt_perf`。
- 全部 DDL 导出在 `migration/001_schema.sql`（78 个对象，含索引；`CREATE ... IF NOT EXISTS`，启动幂等执行，不破坏存量库）。
- 关键表行数基线：`daily_kline` ~10.24M，`limit_up_pool` 469 个交易日，`trade_calendar` 2015–2026（365/366 天/年，`is_open=1` 约 242–244 天/年）。
- 兼容迁移：原 `db.migrate()`/`ensure_indexes()` 在存量库补齐新列/索引；Rust 启动仅执行幂等 DDL，不改列。若旧库缺列，需要后续补齐迁移脚本（记入 NEEDS_CONFIRMATION / 风险）。
- 时间：业务“当前时间”统一北京时间（`+08:00`）；库内时间戳为 `YYYY-MM-DD HH:MM:SS` 字符串或 `YYYYMMDD` 日期字符串。
- 事务：批量 upsert 使用事务；`upsert_row` 用 `ON CONFLICT(keys) DO UPDATE`，与 SQLAlchemy upsert 语义对齐。
- 并发：单进程 SQLite WAL；写事务由 SQLite 单写者串行化；`busy_timeout=30000ms`。

## Redis 缓存
- 地址：`redis://127.0.0.1:6379/0`（与 `app/cache.py` 一致；compose 当前未带 Redis 服务，运行时会熔断降级直查）。
- Key：`{prefix}:{scope}:{md5(py_json(kwargs))[:12]}`；`prefix="api"`，`scope="{router_module}/{function}"`；例如 `api:review/overview:<hash>`。
- 值：完整响应信封 JSON。
- TTL：各接口 5s~86400s（详见各路由 `@cached(ttl=...)`）。
- 降级：连接/读写失败 → 清空 client、30s 冷却期内直接执行 factory；错误不影响响应。
- single-flight：每 key `tokio::sync::Mutex` + 引用计数，引用归零清理表项。
- 前缀失效：`SCAN MATCH {prefix}*` + 边界字符 `/` 或 `:` 过滤 + 分批 DEL。
- 直接 key（非 `@cached`）：`usmarket:last_good`、`crypto:last_good`、代理池 key 等由对应模块按原 key 名读写；Redis 不可用时降级。

## 任务池（非持久化，原语义）
- `TaskManager`：任务 ID 16 位 hex（uuid4 风格随机），状态 `running/done/error`，字段 `result/error/started/finished`，结束 2 小时后惰性清理；`400/404` 查询不存在任务时 message 按原路由文案。
- 原实现是线程；Rust 为 `tokio::spawn` 的受控任务，但仅用于**原本就是进程内非持久化**的任务（选股/回测/游戏/打包/刷新）。持久化状态仍落 SQLite（track、backfill meta、nt 表等）。
