# PROJECT_AUDIT — fight-for-stock（日盈一个点）

> 审计时间：2026-12-24；源仓库：`/Users/sunrise/CodeGround/WebstormProjects/fight-for-stock`（只读，未修改）。
> 本文件填充 `PROJECT_AUDIT_TEMPLATE.md`；机器可读基线见 `routes.csv`、`openapi.json`。

## 1. 项目概况

| 项目 | 实际值 |
|---|---|
| 仓库/服务名称 | fight-for-stock / 日盈一个点 · 复盘与选股回测 |
| Python 版本 | 3.14（`backend/.venv`） |
| FastAPI / Starlette / Pydantic | 0.141.1 / 1.6.0 / 2.13.5 |
| 包管理器 | pip + `requirements.txt`（版本锁定，`backend/.venv` 现存依赖） |
| 启动命令 / worker 数 | Docker：`uvicorn app.main:app --host 0.0.0.0 --port 8000`（单 worker；`UVICORN_RELOAD` 控制热重载）；详见 `start.sh` / `Dockerfile` |
| 服务端口 / 反向代理 | 容器 8000，compose 映射 9988:8000；生产 nginx 反代（`nginx.conf`） |
| 部署方式 | Dockerfile + docker-compose（dev/prod），SQLite 文件挂载 `backend/data` |
| 环境配置来源 | `backend/config.toml` + 环境变量覆盖（`FFS_CONFIG`, `STOCK_DATA_DIR`, `STOCK_DATABASE_URL`, `STOCK_REPORT_DIR`, `ADMIN_EMAIL`, `ADMIN_PASSWORD`, `THS_*`, `STOCK_HOT_RANK_KEEP_DAYS`, `STOCK_FETCH_RETRY`, `STOCK_FF_*`, `WEB_DIST`, `NATIONALTM_MOCK`, `TZ=Asia/Shanghai`） |
| 运行环境（OS/架构） | Linux x86_64（Docker，Debian glibc —— thsdk 的 `hq.so` 需要 glibc>=2.34）；开发机 macOS |

## 2. 目录与启动流程

- 入口文件：`backend/app/main.py`（FastAPI app，`docs_url=/api/docs`, `openapi_url=/api/openapi.json`）。
- Router 聚合位置：`main.py` 逐个 `include_router` 并挂权限依赖。
- 启动初始化：`_verify_tz` → `store.init_db()`（`create_all` + `db.migrate()` + `db.ensure_indexes()`）→ 用户种子/清理过期会话 → `_startup_purge()`（清理废票）→ `data.purge_backup_dir()` → `nationaltm cleanup_mock_if_needed()` → 启动 7 个调度器 → `proxy_pool.try_load()`。
- 关闭清理：无显式 shutdown hook；SQLite WAL checkpoint 在日更收尾执行。
- 配置读取入口：`backend/app/config.py`。
- Docker/CI/部署：`Dockerfile`, `Dockerfile.base`, `docker-compose.yml`, `docker-compose-prod.yml`, `nginx.conf`, `start.sh`。
- 前端：`web/vite-app`（Vue 3 + Vite + TS，独立构建，`vite.config.ts` 代理 `/api`）；已原样复制到 Rust 工程 `web/vite-app`。

## 3. API 汇总

- OpenAPI 基线：**157 paths / 171 operations**（`migration/audit/openapi.json`、`routes.csv`）。
- 统一信封：`{code, message, data}`；错误 HTTP>=400 时 `{code:<status>, message, data:null}`；422 为参数校验文本；未处理异常 500 `"服务器内部错误"` 并记录 traceback。
- 分页：`data = {items, pagination:{page, page_size, total, pages}}`（`pages = max(1, ceil(total/page_size))`）。
- 无 WebSocket / SSE / 文件上传（备份下载为 FileResponse / zip 流）。

| 业务模块 | 路由数(约) | 读写 | 认证 | 迁移优先级 |
|---|---:|---|---|---|
| auth | 3 | 登录/登出/me | public | P0 |
| users | 6 | 读写 | super_admin (`user:manage`) | P0 |
| review | 5 | 读 | public | P0 |
| strategy / pick-perf / backtest | 14 | 读 + 后台任务写 | `/api/stock/{code}/kline` public；其余 `pick:run` | P0 |
| data / backfill_admin | 19 | 读写 + 后台任务 | `data:read` / `data:write` | P0 |
| track | 15 | 读写 + 后台任务 | `data:write` | P0 |
| watchlist/zengzt/cb-volume/us-market/crypto | 18 | 读写 | `watchlist:write` | P0 |
| game | 6 | 读写 + 后台任务 | `game:play` | P0 |
| portfolio | 8 | 读写 | `portfolio:write` | P0 |
| diary | 10 | 读写 + 导出 | `diary:write` | P0 |
| reports | 4 | 读 | `reports:read` | P0 |
| fundflow | 10 | 读 + 2 写 | public / 写 `data:write` | P1 |
| indices/sentiment/live/hot_rank | 19 | 读 + 触发抓取 | public | P1 |
| auction | 5 | 读 + 采集 | GET `data:read` / POST `data:write` | P1 |
| nationaltm | 18 | 读 + 同步/修复 | public / 写 `data:write` | P1 |
| xuanxue | 9 | 读 + 回测 | public | P1 |
| 主应用 health/trading-day/trade-calendar | 3 | 读 | public | P0 |

## 4. 依赖与调用链

- 路由层 `app/routers/*.py`：薄 handler，参数用 FastAPI Query/Body + Pydantic 模型；错误用 `HTTPException`。
- 业务/引擎层：`app/review/engine.py`, `app/xuanxue/*`, `app/strategy/*`, `app/backtest/engine.py`, `app/pick_perf.py`, `app/track/*`, `app/auction*.py`, `app/fundflow.py`, `app/nationaltm/*`, `app/health.py`, `app/backfill.py`, `app/scheduler.py`。
- 数据层：`app/data/store.py`（3372 行，SQLAlchemy Core 动态 SQL + dict 返回）、`app/data/tables.py`、`app/data/db.py`。
- 抓取层：`app/data/fetcher.py`（akshare/腾讯/东财/财联社）、`app/data/rank_fetcher.py`、`app/data/market_live.py`、`app/data/cb_fetcher.py`、`app/data/thsdsource.py`（thsdk，同花顺）。
- 基础设施：`app/cache.py`（Redis 缓存 + single-flight + 熔断降级）、`app/tasks.py`（进程内任务表，TTL 2h）、`app/security.py`（用户/会话/PBKDF2）、`app/proxy_pool.py`（代理池，Redis 存储）。

## 5. Pydantic 模型

已扫描（详见 `migration/audit/models.md`）：`FetchRequest`, `BacktestRequest`, `PickRequest`, `KlineQuery`, `GameNewRequest`, `GameActionReq`, 多个路由内联 `BaseModel`（LoginRequest、Portfolio*、Diary*、Watchlist*、Track*、ImportFlowRequest 等）。
重点兼容风险：缺省/null 区分（`date: str | None` vs `""`）、宽松类型转换（Pydantic v2 对 str/int 的 coercion）、`dict` 无 schema body 的额外字段、Python `int` 与 JSON number 精度、`float('nan')` 序列化（Python 输出 NaN，Serde 输出 null —— 项目层已把 NaN 转 None，见 `store.py` `isfinite`）。

## 6. Depends / Security / Middleware

- 认证：`app/security.py`。`Authorization: Bearer <token>` 或裸 token；会话表 `auth_session` 存 SHA-256(token)，7 天过期；PBKDF2-HMAC-SHA256 200000 轮；旧版稳定令牌 `sha256("ffs::admin::{email}::{password}")` 识别为虚拟 super_admin。
- 角色：`super_admin`（全部 9 权限）、`admin`（除 `user:manage`）、`viewer`（`data:read`, `reports:read`）。
- 权限点：`user:manage, data:read, data:write, pick:run, game:play, portfolio:write, watchlist:write, diary:write, reports:read`。
- Router 级依赖见 `main.py`；`fundflow`/`nationaltm` 写接口用 handler 级 `require_data_write`；`auction` 读/写分属两个 router（同前缀不同方法）。
- 全局中间件：CORS `*`；异常处理器统一信封；无认证中间件（全部用依赖注入）。

## 7. 数据库与缓存

- DB：SQLite（默认 `data/stock.db`，1.8GB，48 张表；`daily_kline` 约 1024 万行）；SQLAlchemy 方言层设计上兼容 MySQL/PostgreSQL（`STOCK_DATABASE_URL`），当前部署实际只使用 SQLite。
- 初始化：`store.init_db()` = `create_all` + `migrate()`（加列/删列兼容旧库）+ `ensure_indexes()`；schema 由 `migration/001_schema.sql` 幂等导出。Rust 迁移不修改现有 schema。
- 运行 PRAGMA：WAL、`synchronous=NORMAL`、`busy_timeout=30000`、`cache_size=-64000`（小内存 -16000）、`mmap_size=256MB`（小内存 64MB）、连接池 15（小内存 8）。
- 事务：写路径用 `db.conn_scope(True)` 事务 + 批量 `upsert_many`；Rust 对应 `pool.begin()` 事务。
- Redis：`127.0.0.1:6379/0`；key = `{prefix}:{module}/{func}:{md5(json.dumps(kwargs, sort_keys=True))[:12]}`；TTL 5s~24h；SCAN 前缀失效（边界 `/` 或 `:`）；不可用时 30s 冷却直查；single-flight per-key 锁。`usmarket`/`crypto`/`proxy_pool` 也直接使用 Redis；不可用时降级。
- 多租户/软删除：无。审计字段：`created_at`, `updated_at`, `last_login_at` 等（字符串北京时间）。

## 8. 后台任务与外部集成

| 能力 | 当前技术 | 持久化 | 重试/幂等 | Rust 迁移方案 |
|---|---|---|---|---|
| 进程内任务（选股/回测/游戏/打包/刷新等） | `tasks.py` dict + 线程 | 否（2h TTL） | 任务 ID 幂等查询 | 保持进程内 `TaskManager` 语义（与原文一致；非持久化是原行为） |
| 日更调度 | `scheduler.py` 后台线程，15:25 北京时间，交易日门禁，失败每 900s 重试最多 3 次 | meta `fetch:daily:<date>` | 幂等步骤 + meta 标记 | tokio 定时循环，保持同一时间/重试/meta |
| 全网热榜 | 09:55–22:30 每 25min，日清理 | `hot_rank_snapshot` | 幂等 | 同上 |
| 代理刷新 | 每 6h | Redis / 文件 | — | 同上 |
| 历史年度回补 | 轮询 meta `history_backfill` 每 5s | `meta` + 每年覆盖度 | 幂等可取消 | 同上 |
| 可转债补扫 | 每日 01:00 后 | meta `fetch:cb_volume:<date>` | 幂等 | 同上 |
| 国家队增量同步 | 02:00–02:05 | `nt_*` 表 | 增量 | 同上 |
| 集合竞价采集 | 09:26–09:29 每 20s | `call_auction_snapshot` | `(date,code)` 幂等 | 同上 |
| 外部数据 | akshare(东财/腾讯/财联社/新浪)、tencent qt、THS SDK、CoinLore/Gate 等加密行情、美国行情源、GitHub 报告仓库、llm?（无） | — | 有限重试（非幂等不自动重试） | reqwest 直连复刻；THS SDK 替换风险见 NEEDS_CONFIRMATION |

## 9. 测试和质量基线

- 原仓库测试：仅 `backend/tests/test_auction.py`（约 20KB，竞价逻辑单元测试）。
- 原仓库无 CI 配置可见 `backend/tests` 外仅 `.github`。
- Rust：`cargo fmt --check`, `cargo check`, `cargo test`, `cargo clippy`；契约测试工具计划见 `migration/CONTRACT_TESTING.md`。

## 10. 部署与运维

- 构建：`Dockerfile`（Python 3.14 + Debian + venv + 前端 dist）；Rust 侧提供多阶段 Dockerfile。
- 健康检查：`GET /api/health`（缓存 30s，返回 `{status:"ok", pool_dates}`）。
- 日志：Python logging（未集中结构化）；Rust 用 tracing 结构化日志，不记录 token/密码/敏感请求体。
- 环境变量：见第 1 节；不含真实密钥（`config.toml` 为占位）。
- 回滚：保留 Python 服务与数据库 schema，Rust 可独立端口启动；网关切换。

## 11. 迁移优先级建议

1. P0 通用：配置、DB、缓存、认证、任务、错误信封、静态 SPA（已完成骨架）。
2. P0 试迁移切片：auth/users/review/system（已完成 IMPLEMENTED）。
3. P0 业务：strategy/pick-perf/backtest、data/backfill、track、watchlist 系列、game、portfolio、diary、reports。
4. P1：market（hot_rank/live/indices/sentiment/fundflow/auction）、nationaltm、xuanxue、调度器与代理池。

## 12. 待确认问题

见 `migration/NEEDS_CONFIRMATION.md`（集中记录，不阻塞其余模块迁移）。

## 13. 审计结论

- 是否具备启动 Rust 骨架条件：YES（原 Python 基线 OpenAPI 已成功导出，171 operations）。
- 首个试迁移模块：auth + users + review + system（覆盖认证、CRUD、只读聚合、缓存、DB 兼容、统一信封）。
- 最高风险：THS 原生 SDK / akshare 封装接口替换；lunar-python 农历算法复刻；多数据库方言（MySQL/PostgreSQL）支持范围；长尾外部数据源可用性。
- 缺少资料：无 Python 侧契约测试基线（仅 auction 单测）；外部源无官方稳定文档/测试账号。
