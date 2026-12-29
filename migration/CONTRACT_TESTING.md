# 契约验证方案（Python oracle vs Rust Axum）

## 基线
- Python 源项目：`/Users/sunrise/CodeGround/WebstormProjects/fight-for-stock/backend`
- 解释器：`backend/.venv/bin/python`；缺 `redis` 时通过 `PYTHONPATH=/tmp/ffs_pydeps` 提供（仅环境补充，未改动源码）。
- OpenAPI：`migration/audit/openapi.json`（157 paths / 171 operations，FastAPI 0.141.1 导出）。

## 运行 Python 参考服务
```bash
cd /Users/sunrise/CodeGround/WebstormProjects/fight-for-stock/backend
PYTHONPATH=/tmp/ffs_pydeps .venv/bin/python -m uvicorn app.main:app --host 127.0.0.1 --port 18081
```
注意：原服务启动会执行启动清理与调度器线程，会对源 DB 写入；契约测试应使用数据库副本（`STOCK_DATA_DIR=<temp copy>`）或仅做只读对比。

## 运行 Rust 服务
```bash
cd oneday-rs
FFS_BIND=127.0.0.1:18080 ./target/debug/oneday-rs
```

## 对比方法
- GET 接口：对相同路径/query 比较 HTTP 状态码、`code/message`、`data` 的 JSON 结构（排序后递归 diff）。
- 认证接口：使用同一用户/密码/旧版 token，对比 401/403/200 与字段。
- 写接口：只对隔离 DB 副本执行，比较写后查询结果；不双发生产写请求。
- 外部实时数据：允许数值随时间变化，比较结构、字段集合、排序与业务不变量；数据源不可达差异单列 `NEEDS_CONFIRMATION`。
- 自动化脚本（收尾阶段）：`migration/tools/contract_diff.py` 读取 `migration/contract_cases.json`，输出差异报告 `migration/audit/contract_diff_report.md`。

## Rust 测试
- 单元/集成测试：`cargo test`（包含路由级 Tower `oneshot`、临时 SQLite fixture、缓存键、认证哈希、分页/错误信封）。
- 静态检查：`cargo fmt --check`、`cargo clippy -- -D warnings`（或记录历史 warning）。

## 本次执行结果（2026-12-24）
自动化对拍脚本（临时目录，输出已记录到各模块文档 / status.json）：
1. **GET 全量 HTTP 对拍**：Python TestAPI TestClient（带会话 token）vs Rust axum HTTP，同一 DB 副本，
   覆盖 133 个 GET/门禁用例：129 个 0 差异；4 个仅动态字段（`update_time` 跨分钟、`db_size.bytes` 文件大小、
   `checked_at` 跨秒、`indices/kline` 非法入参文案已在后续对齐）。
2. **校验文案矩阵**：从 `migration/audit/openapi.json` 自动生成 189 个非法入参用例（min-1 / max+1 / 非整数 /
   空串 / 非法 bool / pattern 不符 / 缺少必填 / 路径参数非整数）：
   `TOTAL cases=189 same=189 diff=0`。
3. **写接口场景对拍**（同一 DB 副本、Python TestClient vs Rust axum）：
   - validation 47/47、diary 10/10、track 9/9、ff_import 3/3、watchlist 14/14、data_admin 14/14、
     data_fetch 3/3、portfolio 11/11、misc_writes 6/6、network_writes 3/3、game 7 步（仅随机 task_id/
     时间戳不同）；
   - 小库 fixture：backup 5/5、backup_cancel 4/4、kline_backfill 3/3、today 1/1、today_fetch 1/1、
     daily_run 1/1（+ light_only 完整执行两边 result=[]）、auction_today 1/1、nt_mock 6/6、nt_trace 6/6、
     cb_backfill 1/1、users 写接口 12 步。
4. **最终路由状态**：`migration/route_status.json` 171 条：168 VERIFIED / 3 IMPLEMENTED / 0 NOT_STARTED。

## 多数据库与 Q-011 回归（2026-12-28）
- `validation_matrix.py`：`generated cases: 189`、`TOTAL cases=189 same=189 diff=0`（Python FastAPI vs Rust axum）。
- `cargo test`：203 passed（含 `db::tests::legacy_schema_auto_migrates_without_data_loss`）。
- MySQL 8 / PostgreSQL 17 容器：自动建表 49 张、108 个 GET 仅 3 个预期外部源 503；diary/watchlist/portfolio/users 写流程响应一致；逻辑备份 zip 下载与恢复新库成功。
- Q-011：`/api/xuanxue/calendar/month` 非法 `month`（`abc`、`2026-12`、`202613`、`999912` 等）两端均 422，文案一致；`202601` 正常 200；`000000`/`170001` 等年限外 422。
- `oracle_compare.py all` 说明：当前 Python 源工作树存在大量未提交的新功能（价格迁移 `auto_migrate`/`adj_factor`、qfq 回测、`price_migration`/`frac_shares` 等）且基准库未迁移新表，导致 `oracle_compare` 出现源端 500 与源新增字段差异；另有实时行情/同花顺/cb-volume 网络波动。已确认新增 `/api/ready` 与源对齐（200）。

## 同库全接口对拍（2026-12-29，最新 Python DB）

### 环境与基线
- Python 参考：`fight-for-stock/backend/data/stock.db`（约 1.8GB，当前源库）；Rust：`oneday-rs`。
- 使用 APFS `cp -c` 克隆统一数据库副本，注入 `kline_price_mode=raw`、`nt_kline_price_mode=raw`、`nt_history_trace_rev=2`、当日调度守卫 `fetch:{daily,hot_rank_prune,call_auction_prune,cb_volume_rescan,factor_preopen,nt_daily_sync,call_auction,track_purge,pick_perf}:{date}` 与固定管理员会话 token；先启动 Rust 完成建表/启动清理/竞价历史验证落库后，将该状态作为 Python 与 Rust 的同一基线（Python TestClient 不执行启动 lifespan，Rust 侧后台循环由守卫与已持久化结果避免额外写库）。
- 两端请求均使用同一管理员 token；排除 `HITHINK_FINANCE_API_KEY` 等外部凭据环境变量；报告目录统一指向 Python 仓库 `stock-report/`。

### GET 全量对拍
- 覆盖当前 OpenAPI 全部 **117 个 GET 路径**，并增加日期/策略/分页/鉴权门禁/北交所排除等变体，共 **206 个用例**：
  - `TOTAL=206 same=196 diff=10`；
  - 10 个差异全部为动态字段或实时外网数据：`/api/nt/overview`（`update_time` 当前分钟 ×2）、`/api/pick-perf/rows`（`updated_at` 写入时间 ×3）、`/api/data/status`（两端独立副本文件大小 `db_size.bytes`）、`/api/data/health`（`checked_at` 跨秒）、`/api/hot-rank/live`（实时榜单 `rank_chg`）、`/api/us-market/snapshot`（外部更新时间）、`/api/crypto/snapshot`（实时币价/涨跌分布）；
  - 去掉实时外网组后的 196 个用例：**189 完全一致，7 仅上述动态字段差异**，无状态码、字段集合、字段值或业务结构差异。

### 非法入参校验矩阵（全方法）
- 基于当前 OpenAPI 自动生成 **202 个** GET/POST/PUT/DELETE 非法入参用例（min-1/max+1/非整数/空串/非法 bool/pattern/缺必填/路径参数非法）：
  - `TOTAL cases=202 same=202 diff=0`。
- 修复：`/api/wencai/favorites/{fid}`、`/api/wencai/subscriptions/{sid}`、`.../runs/{rid}` 路径整数解析失败时 422 message 字段名由通用 `path` 修正为 `fid/sid/rid`。

### 对拍中发现并修复的差异
1. **腾讯日线字段与成交量单位**（`/api/stock/{code}/kline`、`/api/watchlist` 等联网补抓路径）：
   - 现象：Rust 原先只取 `fqkline` 6 列，落库 `turnover/amount=NULL` 且 `volume` 为“手”（Python 主源为“股”），覆盖写会把已有成交量缩小 100 倍；`/api/stock/600519/kline?start=20261101&end=20261225` 返回长度/字段不一致。
   - 修复：`src/store.rs::fetch_kline_tx_rows_url` 改用 `https://proxy.finance.qq.com/ifzqgtimg/appstock/app/newfqkline/get`（仍可由 `TENCENT_KLINE_URL` 覆盖），按 `[start,end]` 过滤，`turnover /= 100`、`amount *= 10000`，按最新行 `amount/(volume*close) >= 50` 判定手→股 ×100（旧 `fqkline` 无 amount 时按手 ×100）。
   - 验证：真实网络 `600519` 20261101~20261225 两端均 40 行；20261225 两端一致：`open=1518.75 close=1531.49 volume=2068100 amount=3166580600 turnover=0.0017`。新增离线单测 `fetch_kline_tx_rows_newfqkline_maps_units_and_filters_range`。
2. **自选均线 0.001 舍入边界**：Rust 朴素浮点求和 vs Python 3.12+ 内置 `sum()` 的 Neumaier 补偿求和；`watchlist`/`store` 均线计算改用 `modules::strategy::factors::py_sum_f64`，19 处 0.001 差异消失。
3. **问财路径参数校验文案**：`src/extract.rs::guess_path_field` 补充 `favorites→fid`、`subscriptions→sid`、`runs→rid`，202 用例全部一致。
