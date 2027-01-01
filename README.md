# 日盈一个点 · oneday-rs

A 股复盘与选股回测系统，由原 Python FastAPI 项目（`fight-for-stock`）迁移至 **Rust + axum 0.8**。
接口契约、权限模型、多方言数据库 schema、Redis 缓存协议、后台调度任务与原实现保持兼容（原 Python 为行为 oracle）。

## 技术栈

- **Web**：axum 0.8 + tower-http（request-id、trace、gzip、可选 CORS、catch-panic；不额外设置 body 上限/请求超时，与原 FastAPI 一致）
- **认证**：全站登录门禁（`/api/*` 除 `/api/health`、`/api/ready`、`/api/docs`、`/api/openapi.json`、`/api/auth/{login,logout,me}` 外均需登录），
  PBKDF2 密码哈希 + 7 天会话，登录失败限流（同 (IP,账号) 5 次 / 同 IP 20 次 / 15 分钟）
- **异步运行时**：tokio
- **数据库**：sqlx 0.8 + `Any` 驱动，无缝支持 SQLite / MySQL / PostgreSQL（`STOCK_DATABASE_URL` 切换）；启动时按方言幂等建表、自动无痛补齐旧库列/清理废弃对象/补索引并记录 `schema_version`（见 `migration/DB_MIGRATION.md`）。SQLite 走文件快照备份，MySQL / PostgreSQL 走逻辑导出（`data.sql` + `schema.sql` + `manifest.json` zip）
- **缓存**：Redis（`redis` crate，保留原 `api/cache.py` key/TTL/single-flight/前缀失效/降级协议；Redis 不可用时自动降级直查）；并补充进程内短 TTL Bytes/JSON 缓存（health 45s、dates 20~30s、overview 30s、data pool 30s、track pool 10s、hot_rank 5~10s）用于 Redis 不可用或高频只读场景
- **HTTP 客户端**：reqwest（上游东财/腾讯/新浪/同花顺/财联社/CoinLore 等抓取）
- **前端**：Vue 3 + Vite + TypeScript（`web/vite-app`，构建产物在编译期由 `build.rs` 打包进 Rust 二进制，由 `src/web.rs` 提供静态资源与 SPA fallback，运行时不再依赖磁盘 dist；通过 `[web].enabled` / `WEB_ENABLED` 可在运行时切换「内嵌前端」或「纯 API 模式」，打包始终内嵌前端）
- **日志**：`tracing` + `tracing-subscriber` 控制台/文件双路输出；文件使用 `file-rotate` 按大小轮转（默认单文件 2 MiB、总数 3 = 1 活跃 + 2 归档）
- **配置**：`config.toml` + 环境变量覆盖（`config.rs`）

## 目录结构

```
src/
  main.rs / lib.rs / app.rs     入口、路由组装、中间件、健康探针、SPA 托管
  web.rs                         内嵌前端静态资源服务（build.rs 打包 web/vite-app/dist）
  config.rs state.rs            配置与共享 AppState
  db.rs store.rs                多方言数据库访问层（SQLite/MySQL/PostgreSQL）与共享数据访问函数
  codes.rs                      北交所（4/8/92、.BJ）排除与代码归一化工具
  thsdsource.rs                 同花顺开放数据 Fuyao 适配（hithink-finance-rs：历史涨跌停池/人气榜/日K兜底/异动）
  tdx.rs                        通达信日K备用源（rustdx-complete TCP，失败降级链最后一层）
  cache.rs tasks.rs security.rs Redis 缓存、后台任务池、认证与权限
  logging.rs                     tracing 日志初始化（console + 文件按大小轮转）
  extract.rs error.rs response.rs time.rs
  nginx.conf / Dockerfile / docker-entrypoint.sh   Alpine 镜像内置 Nginx 反代与 Redis 入口
  scheduler.rs                  后台调度器（10 个循环：日更 / 盘前因子 / 热榜 / 代理池 / 回补 /
                                可转债 / 国家队 / 竞价 / 竞价历史验证 / 问财订阅）
  modules/<module>/             按业务模块垂直切分（watch / fundflow / hot_rank / live / auction /
                                strategy / data_admin / track / nationaltm / xuanxue / game /
                                portfolio / diary / report + auth / users / review / system）
migrations/001_schema*.sql     三方言 schema（SQLite / MySQL / PostgreSQL，幂等）
web/vite-app/                   前端源码（Vue 3 + Vite）
migration/                      审计产物、API 兼容矩阵、模块迁移记录、待确认清单
data/                           SQLite 数据库与缓存（运行时数据）
stock-report/                   每日报告 Markdown
```

## 本地运行

```bash
# 1. 构建前端（产物输出到 web/vite-app/dist）
cd web/vite-app && npm ci && npm run build:only && cd ../..

# 2. 构建并启动后端（默认监听 127.0.0.1:8080）
cargo run --release

# 可选：启动 Redis（不启动时缓存自动降级直查）
redis-server --daemonize yes --save "" --appendonly no --maxmemory 128mb --maxmemory-policy allkeys-lru
```

浏览器访问 `http://127.0.0.1:8080/`。默认管理员账号来自 `config.toml` 的 `[admin]`（可用 `ADMIN_EMAIL` / `ADMIN_PASSWORD` 覆盖）。

纯 API 模式（仍会把前端编进二进制，仅关闭静态资源与 SPA fallback；`/api/*`、`/api/docs`、`/api/health` 正常，其它非 API 路径返回 404 JSON）：

```bash
# 方式一：config.toml [web] enabled = false
# 方式二：环境变量覆盖（SERVE_WEB 兼容）
WEB_ENABLED=false cargo run --release
```

## 配置

优先级：**环境变量 > `config.toml`**。常用环境变量：

| 变量 | 说明 | 默认 |
|---|---|---|
| `FFS_BASE_DIR` | 基准目录（解析相对路径） | 可执行文件/项目根目录 |
| `FFS_CONFIG` | 配置文件路径 | `<base>/config.toml` |
| `FFS_BIND` | 监听地址 | `127.0.0.1:8080` |
| `STOCK_DATA_DIR` | 数据目录（SQLite 库、缓存、THS 会话） | `<base>/data` |
| `STOCK_DATABASE_URL` | 数据库连接串，支持 SQLite / MySQL / PostgreSQL（`mysql://user:pass@host:3306/db`、`postgresql://user:pass@host:5432/db`、`sqlite:///<path>`；兼容 `+driver` 写法） | `sqlite:///<data>/stock.db` |
| `STOCK_REPORT_DIR` | 报告目录 | `<base>/stock-report` |
| `WEB_DIST` | 前端构建产物目录（仅构建时由 build.rs 读取并内嵌） | `<base>/web/vite-app/dist` |
| `WEB_ENABLED` / `SERVE_WEB` | 运行时前端开关：`true`=内嵌前端，`false`=纯 API 模式（覆盖 `[web].enabled`；前端始终打包进二进制） | `true` |
| `REDIS_URL` | Redis 地址 | `redis://127.0.0.1:6379/0` |
| `STOCK_HOT_RANK_KEEP_DAYS` | 热榜快照保留天数（<=0 不清理） | `90` |
| `STOCK_FETCH_RETRY` / `STOCK_FETCH_TIMEOUT` | 抓取重试次数（上限 3）/ 超时秒数 | 配置值 |
| `STOCK_FF_BUDGET` / `STOCK_FF_BREAKER_FAILS` / `STOCK_FF_BREAKER_COOLDOWN` | 资金流抓取预算/熔断 | 配置值 |
| `ADMIN_EMAIL` / `ADMIN_PASSWORD` | 默认管理员 | 配置值 |
| `CORS_ALLOW_ORIGINS` | 允许的跨域来源（逗号分隔；空 = 不启用 CORS） | `""` |
| `AUTH_ALLOW_LEGACY_TOKEN` | 是否启用旧版稳定令牌（仅非默认管理员密码时生效） | `false` |
| `LOGIN_MAX_FAILS` / `LOGIN_IP_MAX_FAILS` / `LOGIN_WINDOW_SEC` | 登录失败限流阈值/窗口秒数 | `5` / `20` / `900` |
| `HITHINK_FINANCE_API_KEY` / `HITHINK_FINANCE_BASE_URL` | 同花顺开放数据 Fuyao（Hithink Financial API，`hithink-finance-rs`）API Key / 服务地址（兼容环境变量 `FUYAO_API_KEY`；也可配置 `[ths] api_key/base_url`） | 空 / `https://fuyao.aicubes.cn` |
| `THS_SESSION_DIR` / `THS_USERNAME` / `THS_PASSWORD` / `THS_LIMIT_CODES` | 同花顺历史配置（`limit_codes` 仍用于 Fuyao 历史回补测试限流；会话/账号字段为 Python 兼容保留，Rust 不使用） | 空 |
| `NATIONALTM_MOCK` | 国家队数据 Mock 模式 | `false` |
| `GITHUB_TOKEN` | 日报仓库拉取 Token（私有库需 repo 权限） | 空 |
| `STOCK_REPORT_REPO` / `GITHUB_REPO` | 日报仓库（`owner/repo`，`GITHUB_REPO` 优先） | `fireinrain/fight-for-stock` |
| `GITHUB_BRANCH` | 日报仓库分支 | `master` |
| `TASKS_WORKERS` / `TASKS_QUEUE_SIZE` / `TASKS_TIMEOUT_SEC` / `TASKS_SHUTDOWN_GRACE_SEC` / `TASKS_RESULT_TTL_SEC` / `TASKS_MAX_RETAINED` | 后台任务池参数（覆盖 `[tasks]`） | 4 / 64 / 7200 / 5 / 7200 / 1000 |
| `WENCAI_COOKIE` / `WENCAI_PROXY_URL` / `WENCAI_TIMEOUT_SEC` / `WENCAI_MIN_INTERVAL_MS` / `WENCAI_MAX_RETRIES` | 问财上游配置（`wencai-rs 0.1.2`，覆盖 `[wencai]`，Cookie 属敏感凭证请勿提交） | 空 / 空 / 25 / 500 / 1 |
| `WENCAI_BASE_URL` | 问财网关/本地 mock 地址（默认 `https://www.iwencai.com`；HTTP 仅测试/内网） | `https://www.iwencai.com` |
| `TDX_ENABLED` / `TDX_TIMEOUT_SEC` / `TDX_AUTO_RECONNECT` / `TDX_RETRY_DELAY_MS` | 通达信日 K 备用源（`rustdx-complete` TCP）开关/单次连接超时(秒)/断线重连次数/重连间隔(ms)，覆盖 `[tdx]` | `true` / `5` / `2` / `0` |
| `SCHEDULER_ENABLED` | 是否启动后台调度循环与启动代理池预热（`false` 用于测试/基准/只读巡检，需自行关闭时再开启） | `true` |
| `RUST_LOG` | 日志级别过滤（控制台与文件共用；默认 `info,tower_http=warn,sqlx=warn`） | `info,tower_http=warn,sqlx=warn` |
| `LOG_CONSOLE` / `LOG_FILE` | 是否输出到 stdout / 文件（覆盖 `[logging].console/file`） | `true` / `true` |
| `LOG_DIR` | 日志目录（相对数据目录解析；默认 `<data_dir>/logs`，容器内持久化到 `/app/data/logs`） | `<data_dir>/logs` |
| `LOG_MAX_FILE_BYTES` | 单日志文件最大字节数（按字节严格轮转） | `2097152`（2 MiB） |
| `LOG_MAX_FILES` | 日志文件总数上限（含活跃文件；`3` = `oneday-rs.log` + `.1` + `.2`） | `3`（1+2） |

启动日志只输出脱敏配置摘要，不打印 token / 密码。

## 健康检查与可观测性

- `GET /api/health`：健康检查（与原实现一致；生产探针请使用该端点）
- 请求/响应透传 `x-request-id`，`TraceLayer` 输出访问日志
- 未捕获 panic 由 `CatchPanicLayer` 兜底返回 500 统一信封，不泄露内部细节

## 后台调度

`src/scheduler.rs` 以 tokio 任务复刻原 `app/scheduler.py` 的 10 个后台循环（单实例语义）：

1. **日更**：交易日 15:25（北京时间）执行涨停/炸板/跌停池、成交额、快照、资金流、涨停跟踪、组合刷新、日线增量、选股收益统计、健康检查；自动价格迁移运行中暂缓不消耗重试；失败 15 分钟重试最多 3 次（按 `fetch:daily` meta 决定完整重跑或只补秒级步骤）。
2. **盘前因子刷新**：交易日 9:15 后刷新自选 / 跟踪非终态 / 活跃组合 / 最近涨停炸板池标的的复权因子，每个自然日只判定一次。
3. **热榜快照**：09:55–22:30 每 25 分钟采集，按自然日清理过期热榜快照与竞价快照。
4. **代理池**：每 30 分钟检查，超过 6 小时刷新 socks5 节点。
5. **K 线按年回补**：每 5 秒轮询 meta 开关 `history_backfill`，回补前补齐缺失年份交易日历。
6. **可转债补扫**：01:00 后对最近收盘交易日重扫。
7. **国家队增量同步**：02:00–02:05 每日一次；价格口径迁移运行中或未切到 `raw` 时暂缓且不写完成标记。
8. **集合竞价快照**：交易日 09:26–09:29 每 20 秒采集。
9. **竞价历史验证**：每 5 分钟巡检，价格口径迁移完成且为 `raw` 时按数据签名过期自动触发后台重算；采集成功与日更完成后也会触发（单飞、持久化缓存、失败冷却 10 分钟）。样本池只处理最近 30 个自然日内（以涨停池最新日期为终点）有过涨停的股票，其余股票不读日 K、不参与评分与收益统计。
10. **问财策略订阅**：工作日 15:40–23:55 每 5 分钟检查到期的启用订阅。

启动时还会执行：容器时区校验日志、安全会话过期清理、无条件清理涨停跟踪死票、备份临时目录清空、国家队 mock 样品清理（按配置）、存量价格口径自动迁移、后台调度器启动。

## 北交所硬性排除与存量清理

- 系统不处理北交所（代码 `4/8/92` 开头或 `.BJ`）股票：抓取、落库、读路径、策略/回测/竞价/国家队/问财结果与前端路由均统一排除（`src/codes.rs`）。
- 存量脏数据不会在启动时自动删除，由超级管理员在「数据管理 → 本地状态 → 清理北交所」手动触发：
  - `POST /api/data/bj-purge?dry_run=true|false`：提交清理任务（迁移进行中返回 409；已有任务运行返回现有 `task_id`）。
  - `GET /api/data/bj-purge/{task_id}`：轮询任务状态与删除统计。
- 集合竞价快照默认按前端表格字段白名单裁剪（`detail=true` 返回全量，Redis 日缓存保留全量）；历史验证改为后台预计算并持久化到 `call_auction_validation_cache`，`GET /api/auction/validation` 只读缓存（返回 `ready/stale/job/universe`），`GET /api/auction/validation/job` 轮询进度，`POST /api/auction/validation/recompute` 强制重算；验证样本池仅保留最近 30 个自然日内有涨停的股票（`universe` 返回窗口与数量，非样本快照计入 `excluded.not_recent_zt`）。
  - 清理内容：28 张代码表 + `track_pool/track_daily` + `watchlist/watchlist_group_item`（联动明细、重建竞价日汇总与日线年汇总、清 `api`/`bf` 缓存前缀、写 `bj_purged_v1/bj_purged_at` meta），支持 dry-run 预览与幂等重跑。

## 日志

- 采用成熟组合 `tracing` + `tracing-subscriber`（门面/格式化）+ `file-rotate`（按字节大小轮转），配置见 `config.toml` 的 `[logging]` 与 `src/logging.rs`。
- 默认同时输出 **控制台（stdout）** 与 **文件**：
  - 日志文件：`<LOG_DIR>/oneday-rs.log`（默认 `<data_dir>/logs`，容器内 `/app/data/logs`，随 `./data` 挂载持久化）；
  - 轮转规则：单文件最大 **2 MiB**、文件总数最多 **3**（`oneday-rs.log` 活跃 + `.1` + `.2` 两个归档，即 1+2 模式），超过上限按字节切分并滚动，旧归档自动淘汰；
  - 级别过滤由 `RUST_LOG` 统一控制；console 与 file 可分别用 `LOG_CONSOLE`、`LOG_FILE` 独立关闭（如 `LOG_CONSOLE=false` 只写文件；`LOG_FILE=false` 只写控制台）；
  - 文件日志初始化失败（目录不可写等）只告警并自动回退控制台输出，不阻断服务启动。

```toml
[logging]
console = true          # 输出到 stdout
file = true             # 输出到轮转文件
dir = "logs"            # 相对数据目录：data/logs；容器内 /app/data/logs
max_file_bytes = 2097152  # 2 MiB
max_files = 3           # 1 活跃 + 2 归档（1+2）
```

## 命令行工具（运维/排障）

Rust 单二进制内置与 Python `backend/scripts/*.py` 对应的子命令（同样支持 `--help`）：

```bash
# 1) 数据库三方言互迁（对应 scripts/migrate_db.py）
oneday-rs migrate-db --from sqlite:////app/data/stock.db \
  --to postgresql://user:pass@host:5432/ffs [--batch 500] [--no-migrate] [--no-verify] [--tables t1,t2]

# 2) 手动/排障触发存量日线迁移为原始价 + 复权因子（对应 scripts/migrate_kline_to_raw.py）
oneday-rs migrate-kline-to-raw [--codes 600519,000001] [--limit 50] [--drop-failed] [--dry-run] [--log-every 20]

# 3) 手动/排障触发国家队日K全量重抓（对应 scripts/migrate_nt_kline_to_raw.py）
oneday-rs migrate-nt-kline-to-raw [--codes 600519.SH] [--limit 50] [--dry-run] [--no-analyze]
```

- 数据库连接从 `STOCK_DATABASE_URL` 或 `config.toml` 读取（`migrate-db` 使用命令行的 `--from`/`--to`）。
- `migrate-db` 与 Python 一致：目标库自动建表/补列/补索引（`--no-migrate` 关闭）、按表分批流式复制且唯一冲突跳过（可中断重跑）、跳过源库废弃表/列并提示、迁移后逐表校验行数（`--no-verify` 关闭）、PostgreSQL 迁移后重置自增序列；失败输出 `迁移失败: ...` 并返回退出码 1。
- 两个 kline 迁移命令退出码：`already_raw`/`dry_run`/`migrated` 返回 0，`partial` 返回 1（与 Python 脚本一致）；服务启动后台自动迁移仍由 `auto_migrate` 流程（`price_migrate::ensure_and_start`）负责，日常无需手动执行。

## 部署（Alpine + 内置 Redis + Nginx）

多阶段 `Dockerfile`（Node 构建前端 → Rust 构建二进制并把 `web/vite-app/dist` 内嵌进二进制 → **精简 Alpine 运行时 + 内置 Redis + Nginx**）：

```bash
docker compose up -d --build       # 开发/试用：构建并运行，映射 9988:8000
docker compose -f docker-compose-prod.yml up -d   # 生产：使用已发布镜像 ghcr.io/fireinrain/oneday-rs:latest
```

- 运行时基于 `alpine:3.20`，安装 `nginx` + `redis` + `ca-certificates` + `tzdata` 并清理 apk 缓存；
  - **Nginx 对外监听 `8000`**（容器端口保持 `9988:8000` 映射），反向代理到内部 Rust `127.0.0.1:8080`
    （配置见根目录 `nginx.conf`：保留 Host/X-Real-IP/X-Forwarded-*、keepalive、300s 超时、gzip、无请求体上限）。
  - `docker-entrypoint.sh` 默认（`EMBED_REDIS=1`）启动内置 `redis-server`（`127.0.0.1:6379`，128MB LRU），
    再同时拉起 Nginx 与 Rust 应用并转发退出信号；任一进程退出容器即退出。
    如需使用外部 Redis：设置 `EMBED_REDIS=0` 与 `REDIS_URL=redis://host:6379/0`。
  - Rust 内部监听 `FFS_BIND=127.0.0.1:8080`；前端由 Rust 内嵌资源提供（Nginx 全量反代，纯 API 模式由
    `WEB_ENABLED=false` 在 Rust 层控制），`WEB_DIST` 运行时不再需要。
  - 健康检查：`wget http://127.0.0.1:8000/api/health`（经 Nginx）。
  - 纯 API 容器：`docker run -e WEB_ENABLED=false ...`，`/` 返回 404 JSON，`/api/*` 正常。
- 容器内默认 `TZ=Asia/Shanghai`、`STOCK_DATA_DIR=/app/data`；挂载 `./data` 持久化 SQLite 库与日志（`/app/data/logs/oneday-rs.log`，2 MiB × 1+2 轮转）、`./stock-report` 读取日报。
- **仅支持单实例部署**：后台调度器无分布式锁（与原实现一致），请勿横向扩容多个同时运行调度任务的副本（Q-009 已确认关闭）。

## 版本发布（GitHub Actions）

`.github/workflows/release.yml` 在推送 `v*` tag 时：

1. 使用 Buildx 构建 **`linux/amd64`** 的 Alpine 镜像（内置 Redis + Nginx，构建时内嵌前端），同时推送到 GitHub Container Registry（`ghcr.io/fireinrain/oneday-rs`）与 Docker Hub（`docker.io/<DOCKERHUB_USERNAME>/oneday-rs`）。推送 Docker Hub 需在仓库 Secrets 配置 `DOCKERHUB_USERNAME`、`DOCKERHUB_TOKEN`。
2. 两个仓库的镜像 tag 均为版本号、`major.minor` 与 `latest`。
3. 不再打包/上传多平台二进制，也不再创建额外的 GitHub Release 产物。

发布示例：

```bash
git tag v0.1.5
git push origin v0.1.5
```

## 测试与检查

```bash
cargo fmt --check
cargo check
cargo test
cargo clippy --all-targets
```

契约测试与行为对比方法见 `migration/CONTRACT_TESTING.md`，逐接口状态见 `migration/API_COMPATIBILITY_MATRIX.md`（由 `migration/tools/gen_routes.py` 生成），各模块实现记录见 `migration/modules/<module>.md`。

## 同花顺 Fuyao 数据源

原 Python 使用闭源 `thsdk` 原生库；Rust 使用 [`hithink-finance-rs`](https://crates.io/crates/hithink-finance-rs) 访问同花顺开放的 Fuyao REST API：

- 在 [Fuyao 控制台](https://fuyao.aicubes.cn/admin/) 申请 API Key，通过环境变量 `HITHINK_FINANCE_API_KEY`（兼容 `FUYAO_API_KEY`）或 `config.toml` 的 `[ths] api_key` 配置；`HITHINK_FINANCE_BASE_URL` / `[ths] base_url` 可覆盖服务地址。
- 未配置 Key 时不启用该源：历史池兜底返回 `{status:"unavailable",source:"thsdk"}`，`/api/live/ths/*` 返回 503「同花顺数据源不可用」，与原降级路径一致。
- 已覆盖：历史涨停/炸板/跌停池回补（按交易日分页遍历 Fuyao 三池）、个股人气榜（24h 热股榜，过滤北交所）、日 K 兜底源（`adjust=none`，腾讯之后、通达信之前）、盘口异动路由（由 Fuyao 个股异动解读字段适配）。Fuyao 公开 API 无股票行业映射接口，行业字段仍由持久缓存 + 东财 `f100` 补齐；真实 Key 在线接口验收已通过（三池/历史K/人气榜/异动实际响应），字段语义差异与人工确认项记录在 `migration/NEEDS_CONFIRMATION.md` Q-002。

## 通达信 rustdx-complete 日 K 备用源

日 K 补抓最终兜底链：**腾讯 `newfqkline` 主源（解析成交额/换手率并按量纲统一成交量为股，兼容旧 `fqkline` 响应）→ 同花顺 Fuyao（配置 API Key 时）→ 通达信 `rustdx-complete` TCP 备用源**。

- 依赖 [`rustdx-complete 1.17.0`](https://crates.io/crates/rustdx-complete)（MIT，通达信行情协议，无需 API Key）。
- 配置 `[tdx]`：`enabled`（默认 true）、`timeout_sec`（默认 5）、`auto_reconnect`（默认 2）、`retry_delay_ms`（默认 0）；环境变量 `TDX_ENABLED` / `TDX_TIMEOUT_SEC` / `TDX_AUTO_RECONNECT` / `TDX_RETRY_DELAY_MS` 覆盖。
- 映射规则：通达信日线为不复权原始价；`vol` 单位为手，落库时 ×100 转为股（与 `daily_kline.volume` 口径一致）；`amount` 取元；过滤盘前 `vol==0` 占位行与非法/NaN 值；不覆盖北交所（直接返回空，由主链处理）。同步 TCP 调用放在 `tokio::task::spawn_blocking` 中并设置整体超时，失败只记 warn 并降级，不影响主请求；腾讯与所有备用源都失败时保留腾讯原始错误语义。
- 真实网络验证（2026-12-29）：`600000` 20261218~20261229 返回 8 根日 K，最后一天 `close=11.44 volume=79706400 amount=897613696`。

## 迁移文档

- `migration/ERROR_CODES.md`：统一错误码与上游 HTTP 错误文案设计（Q-014）

- `migration/audit/PROJECT_AUDIT.md`：源项目画像
- `migration/audit/routes.csv`、`migration/audit/openapi.json`：当前 190 条路由的基线
- `migration/audit/models.md`、`database.md`、`integrations.md`、`dependencies.md`、`deployment.md`、`risk-register.md`
- `migration/API_COMPATIBILITY_MATRIX.md`：接口兼容矩阵
- `migration/NEEDS_CONFIRMATION.md`：待人工确认项（Q-001…）
- `migration/modules/*.md`：各模块覆盖 API、缓存、调度导出、测试与差异
- `migration/PORTING_GUIDE.md`：模块移植规范与共享基础设施 API
- `migration/FRONTEND_POLLING.md`：前端统一市场时钟与轮询策略（`useMarketClock`/`useMarketPoll`、收盘停止/午休降频/隐藏暂停、各页面接口清单）
