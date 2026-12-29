# track 模块迁移记录（涨停跟踪）

## 已覆盖 API（15 / 15，全部，均需 `data:write`）
- 查询：`GET /api/track/pool`（TrackFilter 全部过滤项：status/min_days/max_days/industry/sort_by/sort_dir/view；默认排除终态；`view=todo` 只留可动手票；排序白名单与源一致）、`GET /api/track/pool/{tid}`（含 daily）、`GET /api/track/ready`、`GET /api/track/summary`（近 7 个交易日滚动口径，`window_days: 7`）、`GET /api/track/backtest-stats`、`GET /api/track/task/{tid}`。列表行附带 Kelly 仓位建议（`score_to_win_rate` + `kelly_fraction`，`KELLY_MAX_PCT=0.30`），entered 行另算 `pnl_pct`。
- 写/任务：`POST /api/track/refresh`、`POST /api/track/add`、`POST /api/track/pool-from/{date}`、`POST /api/track/catch-up`、`POST /api/track/purge`、`POST /api/track/pool/{tid}/confirm`、`POST /api/track/pool/{tid}/exit`、`DELETE /api/track/pool/{tid}`、`DELETE /api/track/pool`。

## 实现文件
- `src/modules/track/mod.rs`：路由、只读接口、写操作（确认入场/手工退出/单删/批删）、Kelly 计算。
- `src/modules/track/support.rs`：四档支撑位（一字板坍缩时用前一日收盘/最低价补足下档，`DEGENERATE_SPREAD=0.005`）、`nearest_support`、斐波那契窗口 `[3,5,8,13]`、下影线/十字星/企稳判定、MA 计算、`py_round`。
- `src/modules/track/engine.rs`：核心引擎（对齐 `app/track/engine.py`）——`pool_from_limit_up`（代码/ST/成交额 2 亿/连板 ≤3 过滤，涨停池+K 线组装行）、`catch_up_pool`（`limit_up_pool.date - track_pool.zt_date` 差集补跑，20 日回看，filled/empty 互斥，样本 20 条 + 总数）、`add_manual`、`refresh_all`（先补入池再流转）、`refresh_one`（逐日指标：pull_pct/vol_ratio/avg_vol_ratio/above_support/lower_shadow/is_doji/is_staple/above_ma5/above_ma10/is_fib_window；`days_since_zt > MAX_TRACK_DAYS=7` → expired/max_days；broken_support/too_deep/distribution → exited；watching/pulling_back/ready 状态流转）、`refresh_entered`（止损/止盈/移动止盈）、四种入场信号（缩量回踩企稳、回马枪站上5日线、斐波那契窗口、断板反包；主升/发酵才跑前两种、退潮不跑断板反包；按 score 降序）。
- `src/modules/track/repository.py` 对应 `repository.rs`：`get_track_by_code_zt`、`add_track_pool`、`distinct_track_zt_dates`、`update_track_pool`、`save_track_daily`、`purge_track_dead`（终态/超期/空头排列三类互斥计数 + 连带删明细，默认 dry_run）。
- `src/modules/track/migrate.rs`：支撑位存量修复（对齐 `app/track/migrate.py`）——`backfill_supports` / `reset_misjudged`（`support_rejudged` + `support_rejudged_low` 标记、回填 `track_daily.above_support`）/ `fix_exit_dates` / `daily_migration`（meta `fetch:track_support:<date>` 每天一次）。

## 调度器（日更）
`scheduler::run_daily` 已接入：
1. `fetch::ensure_snapshot` / `ensure_sector_flow` 之后：`track::engine::catch_up_pool(state, None, None, 20)`（涨停跟踪入池补跑）；
2. `track::migrate::daily_migration(state, today)`（支撑位存量修复，每天一次）；
3. 全市场日线更新后：`track::engine::refresh_all(state, CATCH_UP_LOOKBACK)`（状态流转）；
4. `track::repository::purge_track_dead(state, MAX_TRACK_DAYS, false)`（硬删除废票，meta `fetch:track_purge:<date>` 每天一次）。

## 测试与 oracle 对拍
- `cargo test track`：单元测试（胜率曲线、Kelly 封顶/非法/无优势、`py_round` 银行家舍入、支撑位坍缩回退、MA/斐波那契）。
- oracle HTTP 对拍（Python TestClient vs Rust axum，同一 DB 副本）：
  `/api/track/pool`（默认 / `view=all` / 组合筛选）、`/api/track/pool/{tid}`、`/ready`、`/summary`、`/backtest-stats` 全字段 **0 差异**（修复了 `avg_pull_pct` 不四舍五入与缺 `window_days` 两处差异）。
- oracle 写接口/引擎对拍（同一 DB 副本）：
  - `refresh_all(lookback=20)`：两边 `updated=274, ready=0, catch_up.added=300`；`track_pool` 2405 行、`track_daily` 5755 行业务列（除 `created_at/updated_at`）**0 差异**。
  - `add_manual('000573','20261223')`：两边返回 id=3840，行 **0 差异**；重复添加返回 400。
  - `pool_from_limit_up('20261223')`：两边均 0。
  - `catch_up_pool(start=20261215,end=20261223,lookback=5)`：返回 JSON 完全一致。
  - `purge_track_dead(days=7)`：dry_run 与真实删除返回完全一致（`total=176, daily=1335, by_rule={terminal:142, overdue:0, bearish:34}`），删除后两边 `track_pool=2264`、`track_daily=4420`。
  - `run_migration()`：注入一字板/误判/ISO `exit_date` fixture 后两边返回一致（backfill fixed=20、reset=20、daily_backfilled=4418、date_fixed=20）。
- 冒烟：非 ready 确认 400、非 entered 退出 400、单删标记 `exited/manual`、批量 `removed=2`、空 ids 422、未知任务 404、未登录 401。

## 差异 / 待确认
- 无（已迁移部分与源一致）。
- 备注：`engine.refresh_all` 中 `avg_vol_ratio` 仅在 `vol_count > 0` 时写入，且按源实现在 `daily_rows` 为空时跳过更新。

## 写接口 HTTP 场景对拍（2026-12-24 晚，9 步 0 差异）
在同一 DB 副本上预先将 id=70 置为 `ready/entry_price=10/entry_stop=9.5/entry_score=70`，依次调用
`POST /api/track/pool/70/confirm`、再次 confirm（400）、`POST /pool-from/20261223`、
`POST /api/track/pool/70/exit`、再次 exit（400）、`DELETE /pool/70`、再次 DELETE、`DELETE /pool`（ids=[130,203]）、
`DELETE /pool`（不存在 id）——结果与 Python TestClient 完全一致。


## 2026-12-28 最新 Python `bd971dc0` 对齐
- 北交所守卫：limit_up 入池排除 `688` 与 BJ（含 92）、`add_manual` 拒绝 BJ、`refresh_all` 活跃过滤 BJ、`get_track_pool` 读路径 drop BJ、`add_track_pool` 拒绝 BJ。
- `refresh_entered` 改用按 `zt_date/entered_date` 锚定的 qfq 序列并计算 `anchor_f`，止损/止盈/移动止盈写入 `exit_raw`（`raw_close` 优先或 qfq→raw 换算）；support backfill 使用 qfq anchor。

## 2026-12-29 性能优化
- `get_track_pool` 将北交所过滤下推 SQL（移除全量 `drop_bj_rows` 复制）。
- `/api/track/pool`、`/api/track/ready` 按过滤条件 + 数据签名缓存最终信封 JSON Bytes（10s TTL，签名含 COUNT/MAX(id)/MAX(updated_at)），避免 1.7MB 响应重复序列化。
