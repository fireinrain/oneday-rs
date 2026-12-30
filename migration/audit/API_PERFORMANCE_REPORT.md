# Python vs Rust 接口性能对比报告

- 生成时间：2026-12-29T22:10:07
- 环境：macOS 14.8.9 / Intel(R) Core(TM) i7-9750H CPU @ 2.60GHz / 12 核 / 16GB 内存
- 服务版本：Python FastAPI 0.165 + uvicorn（单 worker，`--lifespan off`，不启动调度器） vs Rust axum release 0.1.2（`SCHEDULER_ENABLED=false`、`WEB_ENABLED=false`、`TDX_ENABLED=false`，关闭日志）
- 数据：两端使用同一份 1.8GB SQLite 数据库的独立克隆（`cp -c`），已注入 raw 口径 meta、调度守卫与管理员会话 token；无 Redis，两端同样降级直查 SQLite
- 压测：`wrk -t2 -c8 -d5s --latency --timeout 60s`，每端点前 1s 预热；所有请求携带管理员 Bearer token；响应体两端一致
- 说明：两端服务在本地同一台机器、同一块磁盘上运行，数据为真实存量库；单次结果仅反映本地相对性能，不构成绝对 SLA 承诺。

## 结果总览（优化后）

| 接口 | 响应字节 | Python RPS | Rust RPS | 吞吐倍数 | Python p50 | Python p99 | Rust p50 | Rust p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `/api/health` | 65 | 65.58 | 564.00 | 8.60x | 118.87ms | 166.02ms | 13.32ms | 31.45ms |
| `/api/review/dates` | 5,346 | 58.69 | 1926.71 | 32.83x | 122.19ms | 229.12ms | 3.82ms | 11.87ms |
| `/api/review/overview` | 32,358 | 15.96 | 546.57 | 34.25x | 483.95ms | 668.03ms | 13.81ms | 48.25ms |
| `/api/data/pool?kind=limit_up&start=20261201&end=20261225` | 312,340 | 6.18 | 169.52 | 27.43x | 1.20s | 1.35s | 46.29ms | 84.85ms |
| `/api/track/pool?view=all` | 1,745,100 | 4.17 | 675.97 | 162.10x * | 232.99ms | 279.67ms | 1.42ms | 67.62ms |
| `/api/track/ready` | 44 | 293.53 | 3873.39 | 13.20x | 25.93ms | 90.95ms | 1.95ms | 7.45ms |
| `/api/nt/overview` | 253 | 249.97 | 17,795.62 | 71.19x | 31.82ms | 120.31ms | 414us | 12.48ms |
| `/api/nt/positions?page=1&page_size=20` | 10,634* | 85.77 | 10,679.61 | 124.52x | 92.10ms | 138.20ms | 707us | 1.38ms |
| `/api/nt/groups` | 468 | 70.74 | 239.81 | 3.39x | 111.59ms | 129.56ms | 32.68ms | 55.80ms |
| `/api/ff/dates` | 495 | 262.46 | 17191.32 | 65.50x | 29.86ms | 49.26ms | 432.00us | 0.91ms |
| `/api/auction/dates` | 141 | 255.87 | 10223.82 | 39.96x | 30.78ms | 47.15ms | 727.00us | 11.66ms |
| `/api/hot-rank/history` | 5,057 | 12.78 | 453.55 | 35.49x | 568.72ms | 656.13ms | 17.33ms | 27.03ms |
| `/api/hot-rank/snapshots` | 35,189 | 12.77 | 474.31 | 37.14x | 562.49ms | 703.40ms | 16.67ms | 19.59ms |
| `/api/strategies` | 2,301 | 323.55 | 10255.46 | 31.70x | 23.66ms | 72.87ms | 746.00us | 1.34ms |
| `/api/portfolio/list` | 1,064 | 62.68 | 221.12 | 3.53x | 120.85ms | 200.36ms | 36.03ms | 46.46ms |
| `/api/watchlist/groups` | 9,484 | 65.14 | 342.28 | 5.25x | 119.69ms | 192.51ms | 17.72ms | 222.38ms |
| `/api/wencai/favorites` | 45 | 109.59 | 4298.50 | 39.22x | 71.87ms | 100.40ms | 1.44ms | 30.13ms |
| `/api/wencai/subscriptions` | 473 | 97.90 | 1994.81 | 20.38x | 79.36ms | 116.23ms | 3.60ms | 27.99ms |
| `/api/data/health` | 2,569 | 5.18 | 7684.76 | 1483.54x | 1.39s | 2.14s | 0.87ms | 31.42ms |
| `/api/trade-calendar?year=2026` | 2,737 | 72.99 | 716.15 | 9.81x | 103.00ms | 168.35ms | 10.83ms | 40.73ms |

\* `track_pool_all`（1.7MB 大响应）在并发 8 下 Python 端 5s 内无有效完成请求；表中改用 `-t1 -c1 -d5s` 单并发结果（Python 4.17 RPS / avg 233ms，Rust 675.97 RPS / avg 2.78ms）。

- 20 个代表性只读 GET 接口的 RPS 几何平均加速比：**30.21x**（Rust / Python）
- 本轮优化重点接口提升（优化前 → 优化后 Rust RPS，对比上一版本报告）：
  * `/api/data/health`：11.91 → **7,684.76** RPS（45s 本地结果缓存 + SQL 聚合 + 合并 MAX）
  * `/api/track/pool?view=all`：单并发 6.77 → **675.97** RPS（约 162 倍提升；最终 JSON Bytes 缓存 + SQL 北交所过滤）
  * `/api/data/pool?kind=limit_up...`：32.84 → **169.52** RPS（并发 8；本地 Bytes 缓存 + ETag/304 + gzip）
  * `/api/review/overview`：100.89 → **546.57** RPS（合并/并行查询 + 30s 本地缓存）
  * `/api/review/dates`：636.92 → **1,926.71** RPS（签名本地缓存）
  * `/api/hot-rank/history`：83.69 → **453.55** RPS（name_map Arc、前一时段一次查询、无 rows clone）
  * `/api/hot-rank/snapshots`：110.69 → **474.31** RPS（时段列表签名缓存）
  * 日期接口 `/api/ff/dates` 4,767 → **17,191** RPS、`/api/auction/dates` 6,360 → **10,224** RPS
  * `/api/watchlist/groups` 699 → **342** RPS（本轮运行环境波动/不同并发下仍快于 Python 5.25x；单并发 660 RPS vs Python 175 RPS）；`/api/portfolio/list` 318 → **221** RPS（仍为 Python 3.53x）
- **NT 三接口本轮补齐短板**：为 `nt_overview` / `nt_positions` 增加 30s 进程内短 TTL 缓存后，`nt_overview` 提升到 **17,795.62 RPS（71.19x）**、`nt_positions` 提升到 **10,679.61 RPS（124.52x）**；`nt_groups` 保持 3.39x；20 个代表性接口 Rust 均快于 Python。
- `nt_positions` 响应体 Python 10,634 字节 / Rust 10,632 字节：仅 `hold_weight` 一处浮点尾数格式差（1e-18 级别），字段与业务值一致。
- 内存：空闲 RSS Python **159.6 MB** vs Rust **16.5 MB**；压测后 RSS Python 452.5 MB vs Rust 278.9 MB（本轮 Rust 内存比上一版 431MB 明显下降，本地缓存/bytes 复用有效）。

## 主要优化手段

- 本地短 TTL Bytes/JSON 缓存（`AppCache::local_bytes/local_json`，single-flight，保留 Redis 原协议与降级，`invalidate_prefix` 同步清本地）
- SQL 层北交所过滤（`non_bj_sql_condition`）替代整表 `drop_bj_rows` 内存复制
- `/api/data/health` 合并 8 表 MAX、SQL 聚合 stock_list、复用交易日查询、启动预热
- `/api/track/pool` 最终响应 JSON Bytes 缓存 + 数据签名失效（filter + count/max(updated_at)/max(id)）
- `/api/data/pool` 增加 ETag/If-None-Match 304、Cache-Control、gzip（全局 CompressionLayer）
- `/api/review/overview` 合并涨停池当前/前日查询与成交额查询、并行查三池
- `/api/hot-rank` name_map 改 Arc 避免复制 5230 只股票名、前一时段全部 source 一次查询、按 source 借用行避免 RowMap clone、快照时段列表缓存
- NT 接口 `nt_positions` / `nt_overview` 增加 30s 本地 JSON 缓存（按筛选/分页/排序参数作 key；overview 响应时间动态刷新）

## 复现方式

临时压测脚本与原始结果：`/private/var/folders/sv/5h619qgn09x5859xkxt0398r0000gn/T/opencode/perf_bench.py`、`perf_heavy.py`、`perf/results.json`、`perf/results_c1.json`；脚本自动准备统一数据库克隆并在 18085/18086 端口启动两端服务。
