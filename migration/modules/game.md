# game 模块迁移记录（模拟游戏）

## 覆盖 API（6 条，全部 `game:play`）
`POST /api/game/new`、`GET /api/game/task/{tid}`、`POST /api/game/{sid}/action`、
`GET /api/game/history`、`GET /api/game/{sid}`、`DELETE /api/game/{sid}`。

## 实现
- `store.rs`：game_session/game_step/game_trade/game_bar 的 SQL（会话白名单列更新、step 按 (session_id, day) upsert 并补默认列、事务级联删除）。
- `engine.rs`：纯判断统计（命中率/最大连击/末连击）、交易统计（收益/最大回撤/胜率）、买入持有基准、
  买卖执行（佣金万2.5 + 印花税 0.05%）、结算、快照（双盲时隐藏代码/名称/日期，字段保留空值）。
- `mod.rs`：`POST /new` 通过 `TaskManager` 异步建局（随机选股会逐只补日线，避免长请求）；
  verdict/trade 两套状态机、`dims` 校验（days 5~500、warm_start、capital>=1万）、错误文案逐字对齐。
- 分时：`common::fetch_intraday_trend`（腾讯分时主源、东财 push2delay 兜底）。
- 股票池：读取 `stock_list` 表（不再联网刷新，刷新属于 data_admin 日更）。

## 缓存
无 `@cached`。

## 调度/集成导出
无（不参与调度）。

## 测试
- `cargo test game`：3 个单元测试（clamp、verdict 连击、trade 指标与基准）。
- 冒烟（隔离 DB 副本）：verdict 建局轮询、预测一步、非法动作 400；trade 建局（双盲隐藏 `■■■■`）、
  买入、重复买入 400、卖出（pnl/pnl_pct）、结束结算（含 bench/excess）、历史分页、详情、删除。

## oracle 对拍（2 个端点，0 差异）
同一 DB 副本比较 Rust HTTP 与 Python 路由函数：
`/api/game/history?page=1&page_size=3` ↔ `history()`、`/api/game/{sid}` ↔ `detail(sid)`（会话 27）。
全字段比对 **diffs = 0**。

## 差异 / 待确认
- `ensure_stock_list()` 的联网刷新未在请求内触发；股票池为空时按源返回 400 文案。
- 随机选股的循环与源一致（逐只补 K 线直到命中），可能较慢，故放在后台任务。

## HTTP 场景对拍（2026-12-24 晚）
`POST /api/game/new`（code=600519, days=30, warm_start=5）→ 任务结果快照与源一致（随机 `task_id`
自然不同）；`POST /api/game/{sid}/action`（predict 成功 / 非法 predict 400）、`GET /api/game/{sid}`、
`DELETE /api/game/{sid}`、删除后 404 全部 0 差异。
