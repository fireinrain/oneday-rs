# auction 模块迁移记录（集合竞价）

## 覆盖 API（7 条）
- `GET /api/auction/snapshot?date=&sort=gap_pct&limit=300&order=desc&detail=false`（data:read，@cached 60s，ns `api:auction`；默认按 `TABLE_ITEM_FIELDS` 白名单裁剪，`detail=true` 全量）
- `GET /api/auction/dates`（data:read，@cached 300s）
- `GET /api/auction/history?limit=120`（data:read，@cached 300s）
- `GET /api/auction/validation?max_dates=120`（data:read；只读 `call_auction_validation_cache` 持久化结果，返回 `ready/computed_at/stale/job`，不现场计算）
- `GET /api/auction/validation/job`（data:read；后台验证任务 id/status/running/phase/done/total/progress/max_dates/reason/started_at/finished_at/error/computed_at）
- `POST /api/auction/validation/recompute?max_dates=120&force=true`（data:write；异步单飞启动后台验证）
- `POST /api/auction/capture?date=&force=false`（data:write）

## 代码结构（`src/modules/auction/`）
- `aqs.rs`：`auction_logic.py` 的纯逻辑完整移植 —— 9:25~9:29 行情时间戳过滤、覆盖率/完整性门禁、有快照交易日回退、空值沉底排序（aqs_score 额外沉底不可排名/非候选）、按日汇总、AQS v2（竞价信号 60 + 历史 40 − 风险 ≤40，中性先验填充、rankable/tradable/candidate、blockers、同分位/十分位/排名）、历史特征 `price_features`、涨跌停价与一字板判定、MFE/MAE、Spearman IC 与验证汇总。
- `store.rs`：call_auction_snapshot / call_auction_daily_stat 读写、按日 GROUP BY 回补、120 天清理，以及 get_kline_dates / get_kline_series_many / stock_industry 批量查询。
- `upstream.rs`：腾讯全市场竞价报价（400/批、8 并发、重试与失败批记录）+ 东财 F10 自由流通股本（分页上限 12、按 code 取最新）。
- `snapshot.rs`：`_assemble_items`（环比、量比、5 日均量、板块/行业中位数、超额收益、AQS 批量）+ `_snapshot_all`（质量 meta、市场环境、按日缓存 23h30m）+ 排序截断。
- `validation.rs`：`compute_validation`（T 收盘入场 / T+1 收盘出场、统一成本 0.302% 往返、剔除不可交易/一字板/缺日线，输出按日 IC、分位组合、候选表现，逐日读取快照并用 `call_auction_codes_for_dates` 过滤北交所）；持久化读取 `validation`、数据签名 `validation_data_sig`（v2:日期数:首日:末日:末日行数:日线最新）、后台任务 `start_validation_job`/`schedule_validation_job`/`validation_job_state`（单飞、fresh、cooldown 600s、失败保留旧缓存、task_id `av`+北京时间）。
- 采集 `capture`：行情时间戳窗口、覆盖率 97% 门禁、退避重试（30s×attempt，最多 4 次）、meta 质量记录、缓存前缀失效（`api:auction` 与 `auction:day:<date>`）、自由流通市值换算。

## 缓存
见上表；另 `auction:day:<date>` 完整结果缓存 23h30m（Redis），与源一致。

## 调度/集成导出
- `auction::scheduled_capture(state) -> AppResult<Value>`：09:26~09:29 每 20s（交易日、meta 未完成时）。采集成功（`ok`）后触发 `schedule_validation_job(reason=capture:<date>)`。
- `scheduler::trigger_auction_validation`：日更 `done` 后触发 reason=`daily`；每 300s 的竞价验证巡检循环在迁移未运行且 `kline_price_mode == raw` 时触发 reason=`scheduler`。
- `auction::scheduled_prune(state) -> AppResult<u64>`：热榜循环内每日一次清理（120 天）。
- `auction::prune_once(state, d)`、`capture(state, date, force)`、`day_snapshot(state, d)`、`snapshot_all(state, d)`。
- `src/scheduler.rs` 已接入：竞价采集循环、竞价每日清理、可转债凌晨补扫（01:00，每交易日最多 3 次，命中 0 日视为失败）。

## 数据库
`migrations/001_schema*.sql` 追加源运行期建表 `call_auction_daily_stat`（date/count/avg_gap/gap_up/gap_down/total_amount/total_vol，date 主键）与 `call_auction_validation_cache`（max_dates 主键/engine_version/computed_at/data_sig/payload）。三方言 schema 总表数 55。

## 测试
- `cargo test auction`：19 个单元测试通过（窗口过滤、覆盖率、历史日、排序沉底、按日汇总、分段打分、涨跌停价、历史特征只用过去 K 线、AQS 固定分母/标记、批量分位、Spearman、验证汇总、成本后收益、上游字段解析）。
- 冒烟（隔离 DB 副本，真实 7 个竞价快照日）：
  - `/dates` → 7 个日期；`/snapshot?limit=2` → 完整 AQS v2 字段（约 7s 冷构建后走缓存）；
  - `/history?limit=5` → 按日汇总；`/validation?max_dates=2` → `days=2, samples=2021, ic_mean=0.176, ic_positive_rate=100`（约 10s）；
  - `/capture`（当前 01:5x，非竞价窗口）→ `status=empty`，`stale_date=5557`（全部行情时间戳非当日窗口），未写快照，符合源语义。

## 差异 / 待确认
- 自由流通股本依赖东财 F10；失败时该维度缺失（与源一致）。
- 昨涨停表现/市场环境依赖 review 引擎（已迁移）。
- 真实 9:25~9:29 窗口的采集需在交易时段验证（当前冒烟只能验证拒绝路径）。
- 舍入已统一为 `common::py_round`（Python 银行家舍入）；校验文案已对齐 Pydantic（validation 场景 0 差异）。

## 补充对拍（2026-12-24 晚）
- `POST /api/auction/capture?date=20260101` → `{date:"20260101",status:"unsupported",count:0,message:...}` 与源完全一致；
  `force=bad` → 422 一致。
- 当日非窗口时段 `POST /api/auction/capture`（小库 1 只股票）：两边均返回
  `{date,status:"empty",count:0,message:"行情时间戳不在 9:25~9:30 窗口，或全部停牌/无竞价成交",
  fetched:1,kept:0,total:1,coverage:0.0,stale_date:0,outside_window:1,dead_batches:0,free_float_mv:0,
  ts_min:null,ts_max:null,attempt:1}`（忽略 `fetch_sec` 耗时字段），**0 差异**。
- `meta` 分支对拍（小库 fixture，均 0 差异）：
  - `fetch:call_auction:<today>` 已存在 → `{date,status:"cached",count:0,message:"今日已采集"}`；
  - `auction:retry:<today>` 未到期 → `{date,status:"retry_later",count:0,message:"上次采集不完整，冷却中"}`；
  - 无 meta 的当日非窗口时段 → `{status:"empty",fetched:1,kept:0,total:1,outside_window:1,attempt:1}`。
- 仅真实 09:25~09:30 窗口成功采集分支依赖交易时段，未在本次实测（状态保持 IMPLEMENTED）。

## 成功采集路径夹具对拍（2026-12-24 晚）
源实现 `auction.capture()` 的核心落库/汇总/缓存路径通过可控行情夹具验证：
- Rust：`src/modules/auction/mod.rs` 将采集拆为 `capture`（时间门禁/完成标记/冷却/试次）+ `capture_apply`
  （过滤、自由流通市值、统计、落库、按日汇总、当日缓存）；新增 `#[tokio::test] capture_success_path_saves_snapshot_and_marks_day`，
  用 `ts=<今日>092530`、`total=1` 的夹具调用 `capture_apply`，断言：
  - 返回 `status=ok, count=1, fetched=1, kept=1, total=1, coverage=1.0, stale_date=0, outside_window=0,
    dead_batches=0, free_float_mv=1, ts_min=ts_max=<今日>092530, attempt=1`；
  - `fetch:call_auction:<today>` 完成标记、`call_auction_snapshot` 1 行（price=10.0, pre_close=9.85,
    gap_pct=1.52, vol=1000.0, amount=10000.0, float_mv=100000000.0, free_float_mv=10000000.0,
    turnover=1.2, volume_ratio=2.0, captured_at=<today>092530）、`call_auction_daily_stat` 1 行；
  - 二次 `capture`（非 force）返回 `{status:"cached",count:0,message:"今日已采集"}`；
  - `snapshot_all` 装配 `total=1`。
- Python oracle：同一夹具（monkeypatch `fetcher.fetch_call_auction_spot` 与 `auction._free_float_shares`）
  调用 `auction.capture()`，实际输出：
  ```
  PY capture: {"attempt": 1, "count": 1, "coverage": 1.0, "date": "20261224", "dead_batches": 0, "fetched": 1,
    "free_float_mv": 1, "kept": 1, "outside_window": 0, "stale_date": 0, "status": "ok", "total": 1,
    "ts_max": "20261224092530", "ts_min": "20261224092530"}
  PY row: {"amount": 10000.0, "captured_at": "20261224092530", "code": "600000", "date": "20261224",
    "float_mv": 100000000.0, "free_float_mv": 10000000.0, "gap_pct": 1.52, "pre_close": 9.85,
    "price": 10.0, "turnover": 1.2, "vol": 1000.0, "volume_ratio": 2.0}
  PY meta: True
  PY daily_stat rows: 1
  PY second: {"count": 0, "date": "20261224", "message": "今日已采集", "status": "cached"}
  ```
  与 Rust 单测断言完全一致。
- 真实 09:25~09:30 窗口的腾讯实时抓取（`upstream::fetch_call_auction_spot`）仍需真实交易时段验证，已记录为 Q-002/时间窗口依赖。


## 2026-12-28 最新 Python `bd971dc0` 对齐
- 快照特征与验证改用 `get_klines_many_adjust` 读取带 `raw_*`/`ref_close` 的 qfq 序列，涨跌停锁判定使用 raw bar 与 Python fallback 链；采集/读路径/存储过滤北交所。


## 2026-12-28 `5abeefe7` 对齐（快照字段裁剪 + 历史验证后台持久化）
- 快照白名单：`snapshot.rs::TABLE_ITEM_FIELDS`（50 字段）与 `table_item` 按白名单投影且缺键不补 null；`snapshot(..., detail)` 在排序/截断后按 `detail` 决定是否投影；Redis 日缓存仍保存全量。单测 `table_item_projects_whitelist_without_filling_missing`、`snapshot_projection_detail_sort_and_limit`。
- 验证缓存：`store.rs` 新增 `call_auction_codes_for_dates`（DISTINCT 过滤北交所）、`call_auction_count_by_date`、`get_call_auction_validation`、`save_call_auction_validation`；`validation.rs` 新增 `compute_validation`（逐日取快照，内存不预载全量）、持久化读取、后台任务（单飞/fresh/cooldown/force/失败保留旧缓存/进度回调/清理标记）。
- 路由：移除 `/api/auction/validation` 的 300s 响应缓存；新增 `GET /api/auction/validation/job`、`POST /api/auction/validation/recompute`；`/snapshot` 支持 `detail`（严格 bool 422）。
- 调度：采集成功/日更 done/300s 巡检触发后台验证；新增第 10 个调度循环（`auction_validation_loop`）。
- 前端：同步 `web/vite-app/src/api/index.ts` 与 `src/components/AuctionValidationModal.vue`，同步最新 `dist`（含后台预计算轮询/强制重算 UI）。
- 测试：`cargo test auction` 26 个通过（新增白名单投影/裁剪排序截断/持久化读取与 stale 签名/小样本计算过滤北交所与进度/后台任务单飞 fresh cooldown/HTTP 契约 401、detail 422、force 422、ready/job/recompute 流程）；`cargo test` 全量见提交记录。

## 2026-12-29 对齐 Python `ab999772`/`56c057d1`（历史验证样本池）
- 新增 `store::recent_limit_up_codes(days=30)`：以 `limit_up_pool` 最新日期为终点，取最近 30 个自然日（含首尾）出现过的涨停代码，去重升序并过滤北交所/空值。
- `VALIDATION_VERSION` 升至 3；数据签名追加 `zt30:<latest>:<codes>`，旧 v2 持久化缓存自动失效重算。
- `compute_validation` 先构建 `universe`（`rule/lookback_days/latest_limit_up_date/window_start/codes`），只对样本池代码批量取日 K、行业映射与历史快照（`prev_map`/5 日均量同样只统计样本池）；逐日全量快照行计入 `snapshots_total`，非样本行计入 `excluded.not_recent_zt`；无样本池时跳过计算并返回 `dates` 与空壳 `universe`。
- `validation_method` 追加样本池说明；`aqs.rs::validation_summary` 第 3 条说明改为与源一致的「按 T 日收盘价入场（T 日一字涨停视为买不进）…」。
- 前端同步 `AuctionValidationModal.vue` 样本池说明/剔除项/指南与 `api/index.ts` `universe` 类型并重建 `dist`。
- 测试：`auction::validation` 7 项通过（新增 30 自然日窗口含首尾/空池、非近 30 日涨停股不参与评分与 `not_recent_zt` 计数、v3 缓存/旧版失效与后台任务断言）。


## 2026-12-29 性能优化
- `/api/auction/dates` 在原有 Redis `cached_ok` 外增加 20s 进程内 JSON 缓存，减少高频日期列表 SQL。
