# 部署与运维审计

## 原 Python 部署
- 镜像：`Dockerfile`（基于 `Dockerfile.base`：Python 3.14-slim/Debian glibc + 系统依赖 + `requirements.txt` 锁版本）；构建前端（`web/vite-app` npm build）复制到 `WEB_DIST=/app/web_dist`；后端 `backend/app`。
- 运行：Docker compose `app` 容器，`ports 9988:8000`，`TZ=Asia/Shanghai`，`STOCK_DATA_DIR=/app/data`，`STOCK_REPORT_DIR=/app/stock-report`，`NATIONALTM_MOCK=true`，`THS_SESSION_DIR=/app/data/thsdk`，`WEB_DIST=/app/web_dist`，`UVICORN_RELOAD=1`（开发）。
- 健康检查：curl `http://127.0.0.1:8000/api/health` 每 300s。
- 生产：`docker-compose-prod.yml` + `nginx.conf` 反代；`start.sh` 启动脚本。
- 数据卷：`./backend/data:/app/data`，`./stock-report:/app/stock-report`；`./backend/app:/app/app`（dev 挂载）。

## Rust 目标部署
- 二进制 `oneday-rs`（`cargo build --release`），默认监听 `FFS_BIND=127.0.0.1:8080`（可用 `0.0.0.0:8000` 与 compose 对齐）。
- 配置：`config.toml` + 环境变量（`FFS_BASE_DIR`, `FFS_CONFIG`, `STOCK_*`, `ADMIN_*`, `THS_*`, `WEB_DIST`, `GITHUB_TOKEN`, `STOCK_REPORT_REPO`, `NATIONALTM_MOCK`, `FFS_BIND`）；启动日志只输出脱敏摘要。
- 健康：`GET /api/health`（业务，缓存 30s）；新增 `GET /health/live`（存活）、`GET /health/ready`（就绪，检查 SQLite `SELECT 1`，2s 超时；Redis 非强依赖不参与）。
- 静态前端：`ServeDir(WEB_DIST)` + SPA fallback `index.html`；`/api/*` 不回落。
- 优雅关闭：`SIGINT`/`SIGTERM` → axum graceful shutdown。
- 可观测：tracing 结构化日志 + `TraceLayer` + `x-request-id`（请求/响应头透传）。
- 部署文件计划：提供 `Dockerfile`、`docker-compose.yml`（Rust 服务 + 可选 Redis 服务；因原 compose 未起 Redis，保留降级兼容；文档注明生产建议启用 Redis 以恢复共享缓存）。
- 切流/回滚：Python 原服务保留；Rust 可并行端口启动，按网关路径切流；不修改 DB schema，可随时切回。

## 环境变量清单（不含真实 secret）
`FFS_BASE_DIR`, `FFS_CONFIG`, `FFS_BIND`, `TZ`, `STOCK_DATA_DIR`, `STOCK_DATABASE_URL`, `STOCK_REPORT_DIR`, `STOCK_HOT_RANK_KEEP_DAYS`, `STOCK_FETCH_RETRY`, `STOCK_FF_BUDGET`, `STOCK_FF_BREAKER_FAILS`, `STOCK_FF_BREAKER_COOLDOWN`, `ADMIN_EMAIL`, `ADMIN_PASSWORD`, `THS_SESSION_DIR`, `THS_USERNAME`, `THS_PASSWORD`, `THS_LIMIT_CODES`, `NATIONALTM_MOCK`, `WEB_DIST`, `GITHUB_TOKEN`, `STOCK_REPORT_REPO`, `RUST_LOG`。
