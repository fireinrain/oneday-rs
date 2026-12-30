# nationaltm 模块迁移记录（国家队持仓透视）

## 已覆盖 API（20 / 20，全部）
只读查询（13）：`GET /api/nt/groups`、`/statuses`、`/confidence-levels`、`/latest-date`、`/overview`、`/rank`、`/history`、`/holder-portfolio`、`/positions`、`/detail/{ts_code}`、`/detail/{ts_code}/history-costs`、`/repair-status`、`/report-monitor`（全部公开）。

同步/修复/重分析任务（7）：`POST /api/nt/sync`、`POST /api/nt/sync-incremental`、`GET /api/nt/sync-status/{job_id}`、`POST /api/nt/sync-test-data`、`POST /api/nt/history-trace`、`POST /api/nt/repair`、`POST /api/nt/reanalyze`。
除 `sync-status` 外均需 `data:write`（未登录 401「需要登录」，无权限 403「权限不足」）。

## 实现文件
- `src/modules/nationaltm/mod.rs`：13 条只读接口（概览/分组/状态/置信等级/最新日期/排行/历史/机构组合/持仓分页/详情/历史成本/修复状态/财报监控）。
- `src/modules/nationaltm/engine.rs`：分析引擎 v2（对齐 `app/nationaltm/engine.py`）——多窗口 VWAP（30/60/90 天，`amount/(volume*100)`）、历史回溯成本优先、成本区间（乐观×0.95/基准/保守×1.05）、置信等级 A/B/C/D、三档盈亏率、状态分类（高利/盈利/被套/深套）、变动分析文案、`run_analysis`（DELETE + 全量重写 `nt_positions_analysis`，有股东数据但 0 结果时跳过写库）、`run_repair_analysis`（单事务，异常回滚返回 `{"updated":0,"error":...}`）。
  - 与源一致：`prev_row` 仅在 `is_latest` 分支赋值，因此对全部行恒为 `None`（存量 `change_analysis` 全为「🆕 首次观察持仓」即此原因，已按 oracle 复刻）；`nt_stock_basic` 从 `stock_list` 回填名称。
- `src/modules/nationaltm/fetch.rs`：ETL（对齐 `app/nationaltm/fetch.py`）——东财 datacenter 十大股东/十大流通股东（直连、3 次重试、去重、`SSF_KEYWORDS` 过滤）、东财 push2his 前复权日 K（与 akshare `stock_zh_a_hist` 同参数同字段）、东财 clist 全市场行情基本面（同 `stock_zh_a_spot_em` 字段映射）、`sync_all` / `sync_incremental` / `generate_test_data`、`get_target_codes` / `get_nt_target_codes`；频控（股东 80 次、日 K 50 次、基本面 130 次暂停 5~15s + 每请求随机 sleep）与源一致。
- `src/modules/nationaltm/mock.rs`：mock 合成数据生成（8 个 mock 机构 / 15 只 mock 股票 / 5 个报告期 / TOP10+TOP10_FLOAT）、`detect_mock_sample_data`、`purge_mock_sample_data`（手术式清理：仅删 `nt_shareholders`/`nt_positions_analysis`/`nt_history_cost` 中命中 mock marker 的行，不清空整表）、`cleanup_mock_if_needed`。
- `src/modules/nationaltm/history_trace.rs`：持仓考古（对齐 `history_trace.py`）——东财历史股东抓取、`normalize_name`/`is_match` 模糊匹配、`calc_single_holder`（180 天断档重置、90 日 VWAP×0.95 加仓、减仓按均价）、`save_history_cost`、`run_history_trace(mode)`、`get_repair_targets`。
- `src/modules/nationaltm/fix_stock.rs`：`run_repair`（对 `cost_source LIKE '%近期估算%'` 的股票重算历史成本）。
- `src/modules/nationaltm/jobs.rs`：进程内任务表（对齐 `_sync_jobs` / `_job_seq` / `_running_job` / `_sync_lock`）——全局互斥，运行中重复提交返回 `{job_id,status:"running",reused:true,message:"已有国家队任务运行中，请等待完成后再试",running_job}`（`history-trace` 额外带 `mode`）；任务状态字段 `status/kind/started_at/finished_at/result/error`（`history-trace` 含 `mode`），错误截断 500 字符。

## 调度器
- `scheduler::nt_sync_loop`：北京时 02:00~02:05 每 60s 检查，调用 `fetch::sync_incremental`，meta `fetch:nt_daily_sync:<date>` 保证一天一次（对齐 `scheduler._nt_sync_loop`）。
- `main.rs` 启动时调用 `mock::cleanup_mock_if_needed`（MOCK_MODE=false 时清理样品数据，对齐 `main._startup`）。

## 测试与 oracle 对拍
- `cargo test nationaltm`：13 个单元测试（TAG_GROUPS、状态分类边界、置信等级 12 种组合、变动分析 6 种文案、分组匹配、银行家舍入、secucode、名称标准化/匹配、`calc_single_holder`、分组保序、mock 常量/生成器形状）。
- 只读 13 接口：oracle HTTP 对拍（Python TestClient vs Rust axum，同一 DB 副本）全字段 **0 差异**；此前另对 `store.get_overview/get_positions/...`、`monitor.check_latest_report()` 做全字段对比并修复两处差异（置信等级列表保序、`report-monitor.stock_count_today`）。
- `POST /api/nt/reanalyze`（**VERIFIED**）：同一 DB 副本上对比 `engine.run_analysis()`，两边结果 JSON 完全一致：
  `{"analysis_rows": 11719, "confidence_dist": {"B": 9655, "C": 2055, "D": 9}, "latest_count": 2650, "status": "ok", "total_rows": 11719}`；
  `nt_positions_analysis` 11719 行全列业务比较（除 `update_time`）**0 差异**，`nt_stock_basic` 1557 行 **0 差异**。
- `run_repair_analysis()`：两边均 `{"updated": 2650}`，`nt_positions_analysis` **0 差异**。
- mock 样品检测/清理：同一注入 fixture 下 Python 与 Rust 的 `detect`/`purge` 输出一致（`matched_holders` 顺序、`marker_rows=2`、`deleted={nt_shareholders:2, nt_history_cost:1, 其余 0}`）。
- 实时股东抓取 `fetch_shareholders_em("600000")`：Python 与 Rust 各 100 行，**0 差异**。
- 任务接口：`sync-status/nt0` → `{"status":"not_found"}`；mock 模式 `sync`/`sync-incremental` 任务完成；`sync-test-data` 返回 `stock_count=15, shareholder_rows=270, kline_rows=11745, fund_rows=15`；空库 `history-trace`（incremental/full）、`repair`、`reanalyze` 均按源返回。
- `cargo test`：182 passed / 0 failed（含全部模块）。

## 差异 / 待确认
- live 全量/增量同步依赖东财 push2his 与 clist；本机网络对这两个域不可达，仅验证了请求构造/字段映射/失败降级（按源码返回空并继续），未能联网跑通 live 全流程。
- 东财 datacenter 可联网，实测当日接口可达且与 Python 抓取结果一致。
- mock 合成数据是随机数，无法与 Python 逐值对比，只验证结构/范围/计数。
- 任务表为进程内内存（与源一致，重启丢失），不保证多实例互斥（见 NEEDS_CONFIRMATION Q-009）。

## 补充成功路径对拍（2026-12-24 晚，小库 fixture）
- **mock 模式同步**（`NATIONALTM_MOCK=true`，3 只 `stock_list`，Python TestClient vs Rust axum）：
  - `POST /api/nt/sync` → nt1 done，`result {"date":"20261224","target_codes":3,"nt_hit":3,"kline_ok":3,"fund_ok":3}` **完全一致**；
  - `POST /api/nt/sync-incremental` → nt2 done，`result {"date":"20261224","kline_ok":3,"fund_ok":3,"total_codes":3}` **完全一致**；
  - `POST /api/nt/sync-test-data` → `{date,mode:"test",stock_count:15,kline_rows:11745,fund_rows:15}` 一致，`shareholder_rows` 为随机值（Python 260 / Rust 250，均为 10 的倍数且在 120~480 区间）。
- **history-trace / repair**（小库 + 真实东财历史股东 API + `nt_market_data` fixture，holder=中央汇金资产管理有限责任公司）：
  - 修复前发现源 bug（Q-015）：东财原始行键为 `END_DATE`/`HOLD_NUM` 且日期为 `YYYY-MM-DD HH:MM:SS`，`_calc_single_holder` 读不到 `end_date`/`hold_amount`，两端均返回 0；
  - 用户确认「同步修复两端」后：Python `_fetch_history_holders` 标准化为 `end_date=YYYYMMDD`、`hold_amount=万股（HOLD_NUM/10000）`，Rust `api_row_to_rowmap` 同样标准化；
  - 修复后对拍（6 步 **0 差异**）：
    - `POST /api/nt/history-trace?mode=incremental` → `result {"status":"done","processed":1,"mode":"incremental","total_records":1}`；
    - `GET /api/nt/detail/600000/history-costs` → 1 条 `{"hist_cost":10.21,"total_invest":395367.84,"total_shares":38717.47,"first_buy_date":"20200930",...}`；
    - `POST /api/nt/repair` → `result {"status":"done","fixed":1,"targets":1}`，history-costs 同步更新。
- 至此 nationaltm 20/20 条路由全部 VERIFIED（`migration/modules/nationaltm.status.json`）：13 条只读 HTTP 对拍 0 差异；reanalyze 结果+DB 0 差异；sync/sync-incremental/sync-test-data 在 mock 模式成功路径结果一致；history-trace/repair 真实网络路径输出一致。live 上游依赖 push2his/clist 见 Q-002。


## 2026-12-28 最新 Python `bd971dc0` 对齐
- 历史股东考古仅请求 `RPT_F10_EH_HOLDERS`，统一标准化 `end_date/hold_amount`（万股）并按 `(holder,end_date)` 去重；匹配收紧为精确或前后缀 <=4 字符差异。
- 历史成本按 `nt_history_trace_rev=2` 版本 meta 判定升级；失败票计数；`basis_date → first_buy_date → calc_date` 日期归一化 fallback。
- 分析引擎：股东 SQL/循环限定 `report_type=TOP10` 且过滤北交所；历史成本日期 fallback 补 `calc_date/report end_date`；VWAP 市场行按票缓存消除 N+1。
- 抓取：`save_shareholders/save_fundamentals/get_target_codes` 等过滤北交所；`save_daily_kline_full` 非 full 迁移期跳过、full 扩展起始日期、单事务 `replace_rows` 替换、写入后同步因子；新增 `refetch_raw_kline`；`fix_stock` 跳过北交所。
- history trace 归一化字段与 `api_row_to_rowmap` 双向兼容（原始 `END_DATE/HOLD_NUM` 与归一化 `end_date/hold_amount`）。

## 2026-12-28 P2 收尾
- `repair_analysis_inner` 已预加载最新交易日、复权因子与 `nt_market_data` 行情，改用 `get_multi_window_vwap_preloaded` 纯内存计算（不再逐行查询；与 `run_analysis` 的 market_cache 优化对齐）。
- `save_daily_kline_full` mock 分支已核实与 Python `fetch.py` 一致（mock 不执行 full 删除；真实抓取路径已用 `replace_rows` 单事务替换）。


## 2026-12-29 性能优化（nt_positions / nt_groups / nt_overview）
- `nt_positions`：拆分 WHERE 条件；主查询用 `COUNT(*) OVER()` 一次返回过滤总数（页码越界才回退 COUNT）；默认排序仅对当前页批量回查 `ann_date`（`sort_by=ann_date` 仍保留排序子查询）；`hold_weight` 仍按页内 holder 批量聚合。
- `nt_groups`：5 次独立 COUNT 合并为 1 条 `SUM(CASE WHEN ...)` 条件聚合；聚合计数兼容数据库返回数字/Decimal 字符串。
- `nt_overview`：保持单条聚合 SQL；复测 c8 1.07x、c1 2.21x，已不落后 Python。
- 对拍：21 组 nt 筛选/排序/分页/分组/overview 组合与 Python 0 差异；模块单测 4 passed（新增 positions/groups/overview）。
- 性能复测（同一 1.8GB SQLite 克隆、无 Redis、c8）：
  - `nt_groups` 63.03 -> 257.03 RPS（4.08x）；c1 83.12 -> 285.88 RPS（3.44x）。
  - `nt_positions?page=1&page_size=20` 82.50 -> 82.46 RPS（1.00x）；c1 71.35 -> 86.30 RPS（1.21x，p99 56.52ms -> 16.52ms）。
  - `nt_overview` 238.21 -> 254.32 RPS（1.07x）；c1 167.44 -> 369.44 RPS（2.21x）。

## 2026-12-30 NT 接口短缓存优化
- `/api/nt/positions` 与 `/api/nt/overview` 增加 30s 进程内 `local_json` 缓存（key 含完整筛选/分页/排序参数；`overview.update_time` 每次响应刷新，缓存命中不冻结时间）。
- 同库克隆 c8 复测：`nt_overview` 249.97 -> 17,795.62 RPS（71.19x），`nt_positions` 85.77 -> 10,679.61 RPS（124.52x）；`nt_groups` 70.74 -> 239.81（3.39x）。
- `nt_positions` 响应仅 hold_weight 浮点尾数格式差（10,632 vs 10,634 字节，业务字段一致）。
