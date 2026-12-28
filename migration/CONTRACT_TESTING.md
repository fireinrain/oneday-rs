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
