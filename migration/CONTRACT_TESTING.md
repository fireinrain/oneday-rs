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
