# fundflow 模块迁移记录（资金流）

## 覆盖 API（10 条）
公开：`GET /api/ff/{realtime-flow,dates,board,history,cyb-weight-top,market-amount-top,rank-days,rank-history}`；
`data:write`：`POST /api/ff/{fetch,import}`。

## 实现（`src/modules/fundflow/mod.rs`）
- 板块快照：东财 push2delay clist（行业+概念，字段/分页/重试照源）；失败降级财联社 `x-quote.cls.cn`，分别落 `sector_fund_flow` / `sector_fund_flow_cls`。
- 熔断器（失败计数 + 冷却）与行情源 5 分钟冷却，状态字段 `breaker_status()` 与源一致。
- 大盘实时资金流：东财 `fflow/kline`（emdatah5 优先、push2 兜底），取响应 `data.klines`，按总预算超时。
- 排行：本地逐日滚动求和，不足时按 5/10 日东财口径回退（`src=em`），财联社快照单列（`src=cls`）。
- 创业板权重：中证指数网 sample-detail → 腾讯行情 → 行业补全（持久表 + 东财 f100）→ 落 `ff_cyb_weight`。
- 成交额榜：东财 clist → 新浪排行 → 本地快照，逐级降级并标注 `source`；名次变化 `rank_delta`/`is_new`、TOP 占比（上证+深证综指成交额分母），收盘后落 `ff_amount_top`。
- 榜单历史：`amount`/`cyb` 两个白名单榜，按 code 或 date 查询。
- 缓存：`_cached_by_status` 等价实现（按市场状态分级 TTL + stale-while-error 回退），key 为 `api/{name}:{md5(kwargs)[:12]}`，与 Python `_make_key` 一致。

## 调度/集成导出
- `snapshot_rank_boards(state)`：日更落库两个榜单（对应 `fundflow.snapshot_rank_boards`）。
- `ensure_sector_flow(state, date)`：日更板块资金（对应 `ensure_sector_flow`）。
- `market_status()` / `latest_trading_date()` 供缓存分档与日更使用。

## 测试
- `cargo test fundflow`：4 个单元测试（最新交易日、secid 市场前缀、市场状态、TTL 分档）。
- 冒烟（隔离 DB 副本 + 真实外网）：
  - `/dates` 日期并集；`/board?win=5` → 496 行；`biz=x` → 400；
  - `/history?code=BK0475&days=30` 逐日历史；
  - `/rank-days`、`/rank-days?board=cyb`、`/rank-history?code=600519`、`/rank-history?date=20261205`、无参提示、非法 board 400；
  - `/realtime-flow` → 真实分钟资金流；
  - `/cyb-weight-top?limit=3` → 中证权重 + 行情 + 行业；
  - `/market-amount-top?limit=3` → 东财成交额榜（4s）；
  - `POST /fetch` → 东财返回空后财联社降级 `status=ok count=451`；
  - `POST /import` → `imported=1 dropped=2`；空 rows 400；未登录 401。

## oracle 对拍（5 个端点，修复后 0 差异）
同一 DB 副本比较 Rust HTTP 与 Python 路由函数：
`/api/ff/dates` ↔ `dates()`、`/api/ff/board?date=20261204&biz=industry&win=5` ↔ `board(...)`、
`/api/ff/rank-days` ↔ `rank_days("amount")`；同批还对比了 `/api/auction/dates`、`/api/auction/history?limit=5`（均一致）。
对拍发现并修复：`board_rank` 中同 `net_sum` 的行排序须保持首次出现顺序（Python dict 插入序 + 稳定排序），
Rust 之前用 HashMap 导致并列行顺序随机（96 处差异）。修复后 **0 差异**。

## HTTP 全字段对拍（2026-12-24，10 个 GET 端点）
同一 DB 副本上比较 Python FastAPI TestClient 与 Rust axum HTTP 输出：
`/api/ff/dates`、`/board`（biz=industry/concept、win=1/5、指定/缺省 date）、`/history`、`/cyb-weight-top`、
`/market-amount-top`、`/rank-days`、`/rank-history`，以及 network 组的 `/realtime-flow`：业务字段 **0 差异**
（实时行情字段在两次请求间会随上游刷新）。
本轮对拍发现并修复：
1. `board_rank`：`get_sector_flow_window` 必须与源一致只 `SELECT code, date, main_net ... ORDER BY code, date`，
   否则 `latest` 里多了 `net_5d`，导致 `src` 错误地变成 `em`、`net_sum` 取成 5 日口径（全部 562 行不同）。
2. `market-amount-top`：`amount_top_ratio` 必须对 `fetch_quotes_full` 返回值的所有行求和（源 `sum(v["amount"] for v in q.values())`），
   腾讯 `_tx_raw` 以不带前缀的 `f[2]` 为 key；之前按 `sh000001/sz399106` 查找导致 `top_ratio`/`total_amount_yi` 恒为 None。
3. 全模块 `round_to` 改为 `common::py_round`（Python 银行家舍入）。
4. 补齐 socks5 代理池（`src/proxy_pool.py` → `src/proxy_pool.rs`：Redis key `proxy_pool:socks5_cn`、6 小时刷新、
   120s 冷却、sticky 1h、直连优先），`fetch_realtime_flow` 改走 `proxy_pool::fetch_capital_flow`；`main.rs` 启动 `try_load`、
   `scheduler::proxy_loop` 每 30 分钟检查。
   注：上游 `SOCKS5.txt` 地址当前返回 404/不可达，失败时按源回退 Redis/旧内存节点。

## 差异 / 待确认
- 硬时限用 tokio timeout 代替线程 join。
- Fuyao 公开 REST 无股票行业映射接口（原 Python `thsdsource.industry_map` 仍依赖 thsdk 私有接口；已用真实 Fuyao Key 复核接口清单），行业来源为持久表 + 东财 f100（Q-002 已记录差异）。
- 代理池依赖的 GitHub 源当前不可用；fundflow 实时资金流直连通常可用，直连失败时才依赖代理节点。
- 东财实时数据在两次请求间会变化，实时项仅能保证结构与口径一致。

## 补充修复与对拍（2026-12-24 晚）
- `get_sector_flow_window` 只取 `code,date,main_net` 且 `ORDER BY code,date`（对齐源，修复 `board_rank` 562 行 `src/net_sum` 差异）。
- `amount_top_ratio` 对 `fetch_quotes_full` 返回的全部行求和（对齐源 `q.values()`，修复 `top_ratio/total_amount_yi` 恒为 null）。
- `POST /api/ff/import` 场景对拍 0 差异：`save_sector_flow` 按源 `date = d or r["date"]` 保留行内日期，且只写表内固定列（修复导入行日期被覆盖为空串）。
- `POST /api/ff/fetch` 场景对拍 0 差异（东财为空降级财联社：`source=cls, status=ok, count=451, industry=54, concept=397`）。
- 实时资金流改走 `crate::proxy_pool::fetch_capital_flow`（源 `proxy_pool.fetch_capital_flow`），6h 刷新循环已接入调度器。
- 校验文案对齐：`win/days/limit/code` 使用 Pydantic 文案（validation 场景 0 差异）。

## 2026-12-29 性能优化
- `sector_dates`（合并 em/cls 日期）进程内 30s JSON 缓存，`/api/ff/dates` 与板块查询共用。
