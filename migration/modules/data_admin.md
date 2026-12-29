# data_admin 模块迁移记录（数据管理 / 回补管理）

## 已覆盖 API（19 / 19）
`GET /api/data/pool`、`GET /api/data/status`、`POST /api/data/backup`、
`GET /api/data/backup/{task_id}`、`POST /api/data/backup/{task_id}/cancel`、
`GET /api/data/backup/{task_id}/download`、`POST /api/data/today`、`GET /api/data/health`、`POST /api/data/fetch`、
`GET /api/data/fetch/job/{job_id}`、`POST /api/data/fetch/job/{job_id}/cancel`、`POST /api/data/kline/backfill`。

尚未迁移（仍为占位，后续补齐）：`GET /api/data/health` 与 `backfill_admin` 的 7 条（`/api/admin/backfill*`）。
这些依赖 `fetcher.py`（涨停池/成交额/快照/日K/交易日历抓取）、`backfill.py` 与 `health.py` 的移植。

## 实现（`src/modules/data_admin/mod.rs`）
- `pool`：kind 白名单；start 为空时取最新交易日，end 为空时等于 start。
- `status`：涨停池日期、最近 30 个日线日期、日线覆盖交易日/股票数（30s 进程缓存，等价 `db.kline_stats`）、数据库文件大小。
- 备份任务：全局单任务状态机（task_id `bYYYYMMDDHHMMSS`、进度、取消、60 分钟保留）；
  SQLite `VACUUM INTO` 生成一致性快照（失败时按源回退复制 `.db/-wal/-shm`）；
  `spawn_blocking` + `zip` 分块压缩（compresslevel=1，每 1MiB 检查取消并更新进度）；
  下载为流式响应（`Content-Type: application/zip` + `Content-Disposition`），流结束/断开时删除产物并清空状态。
- 启动回收：`main.rs` 启动时调用 `purge_backup_dir()` 清空 `/tmp/ffs-db-backup`。

## 按年回补（`backfill.rs`）
- 引擎：`backfill_year`（按年增量、`fetch:backfill:<year>` 完成标记、年度汇总重算、可随开随关）、
  `pending_years`（只认完成标记）、`kline_year_status`（Redis 前缀 `bf`，TTL 300）、`running/kill`。
- 7 条管理路由：开关/停止（auto 模式先检测待补年份）、整年删除（失效 `bf` 与 `api:review` 缓存）、
  状态（默认便宜档，`coverage=true` 才聚合）、重算汇总、手工补跑日更（任务池）、日更任务轮询、成交额导入（结构化校验 + 幂等 upsert）。
- 年末截止日落到该年最后一个交易日（trade_calendar）；收盘前 15:30 只回补到前一自然日。
- 调度循环（每 5s 轮询 meta 开关）尚待接入 `scheduler.rs`。
- 差异：未实现 Python 的内存护栏（gc/可用内存等待）；thsdk 历史池兜底已改为 Fuyao 公开 REST（`thsdsource::ensure_history`，未配置 Key 返回 `{status:"unavailable",source:"thsdk"}`，见 Q-002）。

## 数据健康（`health.rs`）
- 8 张关键表的最新日期与「滞后交易日」（trade_calendar 口径，ref 取最近应有的交易日），>3 个交易日标记 stale。
- 日线覆盖：日期数/股票数/最新日期/按年汇总（kline_year_stat，缺失时按年 GROUP BY 现算）/整年空洞（2015~今年）。
- 交易日历状态、股票池总数/688 数/非沪深数。
- 净收益回填缺口（cost_backfill_pending/done/total、untradable_flag_missing）。
- 差异：源 `pick_perf.pending_health()` 需 strategy 模块，暂未合并。
- `log_health(state)` 供日更收尾调用。

## 涨跌停池抓取（`fetcher.rs`）
- `fetch_limit_up`：东财 push2ex `getTopicZTPool/getTopicZBPool/getTopicDTPool`（参数/字段下标对齐 akshare），
  价格 /1000、封板时间 zfill(6)、`up_count` 为 `days/ct`、`zttj` 解析；分别落 `limit_up_pool/break_pool/limit_down_pool`（PK date+code）。
- `ensure_pool_date`：未来日期、非交易日、盘中（当日 15:00 前）、已缓存（顺手补成交额）、
  60 日外或无数据灰带 → `thsdsource::ensure_history`（Fuyao 三池按交易日分页回补；无 Key 返回 `{status:"unavailable",source:"thsdk"}`，Q-002）、正常抓取后写 `fetch:pool` meta 并补成交额。
- `catch_up_recent_pools(days)`：从 `trade_calendar` 取最近交易日，只补缺失池（今天除外），失败仅告警。
- CLS 涨停原因补充（仅当天）未迁移（需要财联社涨停原因接口）。

## 收盘快照（`fetcher.rs`）
- `fetch_all_market_spot`：腾讯全市场批量行情（400/批），只保留涨跌幅 ≥4.5% 的强势样本；
  字段 [2]代码 [3]现价 [6]量 [32]涨跌幅 [37]额(万) [38]换手 [43]振幅 [44]流通市值(亿) [45]总市值(亿)；失败批记录告警。
- `ensure_snapshot(d)`：已有快照 → cached；抓空 → empty 不落库；有数据 → `save_snapshot` 并写 `fetch:snapshot` meta。
- `/api/data/today` 在池已缓存/刚抓取后调用，异常忽略（与源一致）。

## 两市成交额抓取（`fetcher.rs`）
- `tx_market_amount`：腾讯收盘行情，字段 [37]（万元→亿元），用时间戳 [30] 做「日期一致 + ≥15:00」双重校验。
- `em_index_amount`：东财 push2his 指数日线 f57（元→亿元）。
- `fetch_market_amount` / `ensure_market_amount` / `backfill_market_amount`：已入库则 cached；两市均无数据返回 `status=failed` 且不落库；有值则 upsert `market_amount`。
- 与源的差异：官方交易所口径（akshare `stock_deal_daily_sse` / `stock_summary_szse`）在 Rust 侧不可用，直接使用两个降级源（Q-002）。
- 调度接入：`ensure_market_amount(date)`、`backfill_market_amount(days)` 由日更循环调用（日更尚未接线）。

## 测试
- 池抓取实测：`POST /api/data/fetch {start:20261222,end:20261223}` → 任务完成 `fetched=2, cached=0, failed=0`，
  库中 20261222/23 的涨停池（25/32 行）与炸板池（28/18 行）均已写入。
- 回补管理实测：`GET /api/admin/backfill` 状态正常；`?coverage=true` 2.5s 返回 2008~2026 覆盖度（2025：243 交易日/3498 只覆盖/5163 只在场/5574 总数）；`POST` 启动提示已有完成标记、stop 正常；`rebuild-coverage` 33 年/33 票年；删除空年份 1991 → 0；成交额导入 1 行并自动合计、非法日期 400；`daily-run` 返回 task_id 且任务体报「daily scheduler 未接入」、未知任务 404。
- 健康检查实测：`GET /api/data/health` 返回 8 张表滞后（daily_kline 14 个交易日、sector_fund_flow 14、yesterday_zt_perf 14，其余 1）、日线 8009 日/5237 只/最新 20261204、无整年空洞、股票池 5574（688 共 619）、pick_perf 回填缺口 0/6545/6826。
- 快照实测：`ensure_snapshot("20261223"/"20261222")` → `status=ok, count=95`，`market_snapshot` 两日各 95 行。
- `cargo test`：77 passed（data_admin：备份目录常量、保留分钟数、成交额时间戳门禁）。
- 成交额抓取实测（隔离 DB 副本 + 真实网络）：`backfill_market_amount(3)` → `{filled: [], failed: []}`（近 3 日已有数据）；
  `ensure_market_amount(20251219/20251218)` → `status=failed` 且未落库 —— 本环境 `push2his.eastmoney.com` 不可达、
  腾讯时间戳为 `20261223` 被日期校验拒绝，与源「三源都拿不到则返回 None，交由上层重试」的语义一致；
  官方交易所源在 Rust 侧缺失已记入 Q-002。
- 冒烟（隔离 DB 副本）：`/api/data/pool`（默认最新交易日、非法 kind 400）；
  `/api/data/status`（469 个池日期、8009 个日线交易日、5237 只股票、1.89GB）；
  备份启动 → 进度轮询 → 重复提交同一 task_id → 取消 → 最终 `finished=true, status=failed, error=已取消`
  且临时目录被清理；未知任务 404。
  完整下载路径未冒烟（1.8GB 压缩耗时较长）。

## HTTP 对拍与修复（2026-12-24）
对拍发现并修复：
1. `GET /api/data/status`：`db_size` 必须与源 `db.database_size()` 一致，返回
   `{"dialect":"sqlite","source":"exact","bytes":<db+wal+shm 总字节>,"file":"stock.db"}`（之前只返回字节数）。
2. `GET /api/data/backup/...`、`/api/data/fetch/job/f-unknown`、`/api/admin/backfill/daily-task/t-unknown`
   等未知任务路径与源一致（404 信封）。
3. `GET /api/admin/backfill?coverage=true`：补拉缺失年份交易日历（新浪源，见下），且 `kline_year_code_cnt`
   为空而 `daily_kline` 非空时自动重算一次（对齐 `store.kline_year_code_counts()`）。
4. `GET /api/data/health`：`checked_at` 改为带 `+08:00` 的 ISO 秒格式；`kline.by_year` 去掉多余的 `rows` 字段；
   `pick_perf` 合并 `pending_health()` 与 `pick_perf_cost_gap()`（对齐源字典合并）。
5. 全仓舍入统一 `common::py_round`；`/api/data/pool`、`/api/admin/backfill`、`/api/data/status`
   在合法入参下与源 HTTP 对拍 **0 差异**（仅 `db_size.bytes` 因各自 DB/WAL 实际大小不同属正常差异）。

## 交易日历（`src/calendar.rs`）
- 对齐源 `fetcher._fetch_and_save_calendar_year`：新浪 `https://finance.sina.com.cn/realstock/company/klc_td_sh.txt`
  (`var datelist="..."`) + 自定义 JS 编码解码（`_139` → `R()`），补齐 1992-05-04 并按年拆分，
  写 `trade_calendar`（开市日 is_open=1、其余自然日 is_open=0）。
- 与 akshare `tool_trade_date_hist_sina` 实测对拍：8797 个交易日，**0 差异**。
- `system::ensure_calendar_year` 与 `backfill::compute_year_status` 均使用该实现。

## 差异 / 待确认
- `VACUUM INTO` 代替 Python `sqlite3.Connection.backup`（语义同为一致性副本）。
- 下载结束后的清理用流状态 Drop 实现（等价 BackgroundTask）。
- `POST /api/data/health` 之外的健康检查字段（如 `checked_at`）为实时时间，跨秒时与源不同属正常。
- 日更接入状态：`ensure_pool_date`/`run_light_steps`/`refresh_klines`/`refresh_portfolios`/`ensure_snapshot`/
  `ensure_sector_flow`/`snapshot_rank_boards`，以及 track 入池/流转/清理/存量修复、pick_perf 日更步骤均已接入
  `scheduler::run_daily`。

## 补充修复与场景对拍（2026-12-24 晚）
- `refresh_kline_year_stat` 第二个返回值修复为票年 `(year, code)` 数（修复前 `POST /api/admin/backfill/rebuild-coverage` 返回 `code_years=33`，源为 `48014`）。
- `POST /api/data/fetch` 非法日期按源返回 500（`datetime.strptime` 未捕获异常）；已缓存交易日返回 job 并完成（`cached=1`）。
- `POST /api/admin/backfill/market-amount` 越界值文案对齐 Python float 格式（`-1.0`）。
- 场景对拍（Python TestClient vs Rust axum，14 步，0 差异）：`/api/admin/backfill`（stop / start / 未知动作）、`/delete`（越界/空年）、`/rebuild-coverage`、`/market-amount`（空/非法日期/越界/合法）、`/api/data/fetch`（已缓存日/未来日/非法日期）、`/api/data/fetch/job/{id}/cancel`、`/api/data/health`、`/api/data/status`。
- 其余：未知 backup/fetch job 404 已对拍；`/api/data/kline/backfill`、`/api/data/today`、`/api/data/backup`（1.8GB）依赖网络/耗时未逐值对拍（保持 IMPLEMENTED，并记录在 NEEDS_CONFIRMATION Q-002）。

## 补充成功路径对拍（2026-12-24 晚，小库 fixture）
- **数据库备份**（`POST /api/data/backup` → 轮询 → cancel → download → 再查）：
  - start `{task_id:"b...",status:"running"}`；status `{status:"done",progress:100,finished:true,cancelled:false,error:null}`；
    `raw_size` 两边一致 `536576`（`zip_size` 因压缩器/时间戳不同：14813 vs 15362，属正常）；
  - 对已完成任务 cancel → `{ok:true,finished:true,status:"done"}`；下载返回 200（zip 二进制）；下载后再查 404「task not found」；
  - 5 步对拍 **0 差异**（忽略 task_id/stamp/zip_size/raw_size）。
- **全量日K补全任务**（`POST /api/data/kline/backfill`，小库 3 只股票且 20261223 日线已存在）：
  - `{job_id:"f1",total:3,started:true}`；job 状态 `{requested:3,done:3,fetched:0,cached:3,failed_count:0,finished:true}`
    （修复前 Rust `requested` 为 0：源 `fetch_job` 在无 `requested` 时回退 `total`），3 步 **0 差异**。
- **`POST /api/data/today`**：小库预置当日 `limit_up_pool` + `market_snapshot` 后返回
  `{date:"20261224",status:"cached",fetched:false}`，与源一致；其它时间分支未逐值对拍。
- **`POST /api/admin/backfill/daily-run?light_only=true`**：提交响应结构一致（`task_id` 随机），后台完整执行未逐值对拍。

- **备份运行中取消**（小库 + 80MB `_filler` 让压缩阶段耗时，`POST /api/data/backup` → 0.3s 后
  `POST /api/data/backup/{task_id}/cancel` → 轮询）：4 步 **0 差异**：
  - cancel 返回 `{ok:true,finished:false}`；
  - 随后状态 `{status:"failed",progress:0,finished:true,cancelled:true,error:"已取消",zip_size:null,raw_size:null,stamp:null}`；
  - 两边完全一致（忽略 task_id）。

- **`POST /api/data/today` 实时抓取分支**：小库不预置当日池 → 两边均返回
  `{date:"20261224",status:"ok",fetched:true,limit_up:62,break:23,limit_down:14,trading_day:true}`（0 差异）；
  预置池+快照时返回 `{status:"cached",fetched:false}`（0 差异）。
- **`POST /api/admin/backfill/daily-run?light_only=true` 完整轻量步骤**：提交后轮询 `/daily-task/{tid}` 至完成，
  Python 与 Rust 均返回 `{status:"done",result:[],error:null}`（Python 19.0s / Rust 11.1s；忽略 started/finished）；
  `light_only=bad` 两边 422。`light_only=false` 的完整日更耗时 20+ 分钟未对拍。


## 多数据库与逻辑备份（2026-12-28，Q-001 / Q-008）
- 数据库层切换为 `sqlx::AnyPool`（SQLite / MySQL 8 / PostgreSQL 17），`/api/data/status` 的 `db_size` 按方言返回 `{dialect,source,bytes[,file]}`，失败返回 `{dialect,source:"unavailable",bytes:null,error}`。
- 备份：
  - SQLite：`VACUUM INTO` 快照（失败回退复制 `.db/-wal/-shm`），`backup_type="snapshot"`。
  - MySQL / PostgreSQL：逻辑导出到 zip（`data.sql` + `schema.sql` + `manifest.json`，格式 `logical-dump-v1`），`backup_type="logical"`；MySQL 头部 `SET NAMES utf8mb4;`，PostgreSQL 尾部输出全部自增序列 `setval` 重置语句。
  - 状态/开始响应补充 `dialect` 与 `backup_type` 字段，与源一致；`bytes` 大小、取消、60 分钟过期、下载清理语义保持一致。
- 真实容器验证（MySQL 8 @13306 / PostgreSQL 17 @15432）：自动建表 49 张、`schema_version=2`；备份 zip 生成与下载；解压后 `schema.sql` + `data.sql` 恢复到新库成功（49 表、管理员与 smoke 数据完整）；108 个 GET 仅 3 个预期外部源 503；diary/watchlist/portfolio/users 写流程两库响应一致。
- 迁移：启动自动执行 `apply_table_schema → migrate_legacy → apply_index_schema → ensure_indexes → meta.schema_version`，设计见 `migration/DB_MIGRATION.md`。

## 自动价格迁移离线夹具验收（补充）
- `price_migrate::tests::offline_fixture_daily_nt_history_migration` 使用 SQLite 临时库 + Axum mock（腾讯日K、东财国家队日K、新浪复权因子、东财历史股东）端到端覆盖：
  - daily 80% 护栏（8/11 完成时不丢弃失败票）、`mkraw:done` 断点跳过、旧 `amount/turnover` 保留、失败轮次达阈值且完成度 >=80% 后丢弃失败票并清标记、最终切换 `raw`；
  - 国家队日K全量重抓替换、原始量价入库、因子同步、`nt_kline_price_mode` 切换 `raw`；
  - 历史成本 `basis_date IS NULL` 触发 `needs_basis_upgrade`，考古重算写入 `basis_date` 并消除待升级状态。
- 真实 1.8GB 存量库 + 在线外部源验收仍记 `NEEDS_CONFIRMATION.md` Q-016/Q-023。


## 2026-12-28 最新 Python `bd971dc0` 对齐
- 新增 `src/codes.rs` 北交所判定/过滤工具与 `data_admin/bj_purge.rs` 存量清理（28 代码表 + track/watch 连带明细 + 竞价/年汇总重建 + 缓存失效 + meta 写入 + dry-run/幂等）。
- 新增路由 `POST /api/data/bj-purge`、`GET /api/data/bj-purge/{task_id}`（super_admin；迁移中 409；已有任务复用；轮询字段对齐 Python）。已补本地 HTTP 契约 `data_admin::tests::bj_purge_http_contract_auth_validation_tasks_and_polling`（401 未登录、403 非超管、dry_run 非法 422、迁移中 409、已有任务复用、轮询 running→done 字段、未知/不匹配 404、实际删除与 meta），两条路由状态升为 `VERIFIED`（`OFFLINE_VERIFIED`）。清理逻辑单测 `bj_purge::tests::purge_dry_run_delete_related_and_idempotent` 通过。
- `fetch_limit_up` 对齐 Python 补财联社当日涨停原因 `up_reason`（仅当日、接口成功才补、失败降级不影响主池；代码解析器单测 `cls_up_reason_parser_normalizes_codes_and_ignores_bad_rows`）。
- `db::upsert_row/upsert_many/replace_rows` 对齐 Python `_filter_cols`/`_default_conflict_keys`：未知列裁剪、缺省主键/唯一约束冲突键推导、按列集合分组；SQLite/PG 无多余键列时保持普通 INSERT。单测 `upsert_filters_columns_defaults_conflict_keys_and_groups_rows`。
- 自动迁移对齐：进度回调、NT 迁移延迟分析、历史成本 full 重算与三态完成 message、启动顺序（时区校验/无条件死票清理/mock 清理先于自动迁移）。
- 启动与生命周期：README/配置补齐 `[tasks]`/`[wencai]`、任务池配置与 panic 隔离、`security` status 默认禁用；前端同步北交所清理 UI 与 `fmtWan`。

## 2026-12-29 真实 1.8GB 存量库实测（Q-023）
- 真实库副本 1,900,994,560 字节（原 51 表；`daily_kline=10,286,978`、`nt_market_data=2,322,469`、`limit_up_pool=22,785`、`stock_list=5,574`，无 `adj_factor`）。
- Rust 启动自动迁移：51→58 表、创建 `adj_factor`/`call_auction_validation_cache` 等、`schema_version=3`、`kline_price_mode=migrating`、`nt_kline_price_mode=legacy_qfq`，业务表行数保持不变。
- CLI：`migrate-kline-to-raw --dry-run --limit 3` → `codes=5237, pending=3, mode=legacy_qfq, status=dry_run`；`migrate-nt-kline-to-raw --dry-run --limit 3` → `market_codes=1548, market_rows=2322469, target_codes=0, status=dry_run`；真实单票 `--codes 000001 --limit 1` → `status=migrated, rows=3157, mode=raw`，`adj_factor(000001)=32`、最新日线 `20261228` 写入成功（外部行情源在线）。
- 未在本次会话跑完 5237 只全量后台迁移（预计数小时且受外部源限流），全量完成仍归 Q-023 说明项。


## 2026-12-29 Fuyao 真实 Key 在线验收（Q-002）
- 真实 `prices/historical(adjust=none)`：600000 在 20261218~20261229 返回 8 条（首条 close=10.41、amount=516867851.67、volume=49476486；末条 20261229 close=11.2），日期 ms 东八区转换/字段映射正确。
- 强制腾讯 fqkline 失败后 `store::ensure_kline_tx` 走 Fuyao 兜底：真实落库 8 行、最新 20261229 close=11.2、amount 写入成功。
- 三池真实响应（date_ms=20261228）：limit_up total=53/pages=3、limit_break total=16/pages=1、limit_down total=59/pages=3；真实字段映射修正：涨停 `open_times→break_count`、炸板 `first_seal_time→first_seal`。
- `ensure_history(state,"20261228")` 真实回补成功：up=53/br=16/dn=59，写入 `fetch:ths_backfill` 标记，二次调用返回 cached 不再请求。


## 2026-12-29 通达信 rustdx-complete 日K备用源
- 日K补抓源链：腾讯 `newfqkline` 主源（字段映射/量纲归一与 Python akshare `stock_zh_a_hist_tx` 对齐）→ 同花顺 Fuyao（若配置 API Key）→ 通达信 `rustdx-complete 1.17.0` 备用源。
- 新增 `src/tdx.rs`：TCP 阻塞调用放入 `spawn_blocking` + 外层超时；`[tdx]` / `TDX_*` 配置；`vol` 手→股（×100）、过滤盘前 `vol==0` 占位；北交所与非 6 位代码快速拒绝；失败只 warn 不覆盖主链原始错误。
- 价格迁移 `price_migrate.rs` 按年抓取同样使用 `store::fetch_kline_fallback_rows`（含备用链）。
- 真实网络验证：`600000` 20261218~20261229 返回 8 根日K（最新 close=11.44, volume=79706400, amount=897613696）。
- 单测：`tdx::tests` 4 项（市场映射/手转股与占位过滤/配置默认/禁用与非法代码不联网），`store::fetch_kline_chain_uses_rustdx_fallback_and_preserves_tx_error`（腾讯空→注入 rustdx 行兜底、腾讯失败且禁用 tdx 保留原错误、空结果不误报）。

## 2026-12-29 同库全接口对拍修复（腾讯日线字段/单位）
- 同库全量 GET 对拍（206 用例：196 完全一致，10 动态字段/实时源差异，0 功能差异）中发现并修复：Rust 腾讯日线此前只取 `fqkline` 的 6 列（无 amount/turnover，volume 为手），在 `ensure_kline_tx` 覆盖写时会把已有“股”单位成交量改成手。
- 现改用 `proxy.finance.qq.com/.../newfqkline/get`（可用 `TENCENT_KLINE_URL` 覆盖）：过滤 `[start,end]`，`turnover /= 100`、`amount *= 10000`，按最新行 `amount/(volume*close) >= 50` 判定手→股 ×100（旧 fqkline 无 amount 时按手 ×100）；与 Python 抓取一致。
- 真实网络验证 `600519` 20261101~20261225：两端均 40 行，20261225 `open=1518.75 close=1531.49 volume=2068100 amount=3166580600 turnover=0.0017`。
- 单测：`store::tx_fixture_tests::fetch_kline_tx_rows_newfqkline_maps_units_and_filters_range`。

## 2026-12-29 性能优化（2026-12-29）
- `/api/data/health`：8 表 MAX(date) 合并单 SQL；`stock_list` 统计（total/688/non_sh_sz）改 SQL 聚合并带北交所过滤；复用交易日判断/最新日期；结果进程内短 TTL 45s 缓存（`checked_at` 每次刷新），scheduler 开启时启动预热。
- `/api/data/pool`：`store::get_pool` SQL 层过滤北交所；响应增加 `ETag` / `Cache-Control: private, max-age=30`，支持 `If-None-Match` 304；进程内 Bytes 缓存 30s；依赖全局 `CompressionLayer` 实测 gzip 生效。
