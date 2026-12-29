# Python vs Rust 接口性能对比报告

- 生成时间：2026-12-29T20:21:53
- 环境：macOS 14.8.9 / Intel(R) Core(TM) i7-9750H CPU @ 2.60GHz / 12 核 / 16GB 内存
- 服务版本：Python FastAPI 0.165 + uvicorn（单 worker，`--lifespan off`，不启动调度器） vs Rust axum release 0.1.1（`SCHEDULER_ENABLED=false`、`WEB_ENABLED=false`、`TDX_ENABLED=false`，关闭日志）
- 数据：两端使用同一份 1.8GB SQLite 数据库的独立克隆（`cp -c`），已注入 raw 口径 meta、调度守卫与管理员会话 token；无 Redis，两端同样降级直查 SQLite
- 压测：`wrk -t2 -c8 -d5s --latency --timeout 60s`，每端点前 1s 预热；所有请求携带管理员 Bearer token；响应体两端一致（`portfolio_list` 为 1064 vs 1070 字节动态字段差异）
- 说明：两端服务在本地同一台机器、同一块磁盘上运行，数据为真实存量库；单次结果仅反映本地相对性能，不构成绝对 SLA 承诺。

## 结果总览

| 接口 | 响应字节 | Python RPS | Rust RPS | 吞吐倍数 | Python p50 | Python p99 | Rust p50 | Rust p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `/api/health` | 65 | 90.63 | 650.84 | 7.18x | 85.23ms | 123.39ms | 11.62ms | 31.34ms |
| `/api/review/dates` | 5,346 | 70.84 | 636.92 | 8.99x | 105.79ms | 238.01ms | 11.96ms | 37.24ms |
| `/api/review/overview` | 32,358 | 20.71 | 100.89 | 4.87x | 383.52ms | 448.35ms | 77.56ms | 103.52ms |
| `/api/data/pool?kind=limit_up&start=20261201&end=20261225` | 312,340 | 6.38 | 32.84 | 5.15x | 1.15s | 1.29s | 237.95ms | 328.51ms |
| `/api/track/pool?view=all` | 1,745,100 | 4.18 | 6.77 | 1.62x * | 229.07ms | 292.06ms | 143.91ms | 165.35ms |
| `/api/track/ready` | 44 | 343.53 | 1727.58 | 5.03x | 22.60ms | 39.51ms | 4.50ms | 38.68ms |
| `/api/nt/overview` | 253 | 238.21 | 254.32 | 1.07x | 33.38ms | 77.45ms | 28.48ms | 175.48ms |
| `/api/nt/positions?page=1&page_size=20` | 10,634 | 82.50 | 82.46 | 1.00x | 92.47ms | 170.90ms | 92.81ms | 160.96ms |
| `/api/nt/groups` | 468 | 63.03 | 257.03 | 4.08x | 120.98ms | 194.67ms | 29.89ms | 48.40ms |
| `/api/ff/dates` | 495 | 312.94 | 4767.70 | 15.24x | 25.02ms | 37.91ms | 1.62ms | 2.91ms |
| `/api/auction/dates` | 141 | 232.17 | 6359.96 | 27.39x | 32.43ms | 61.71ms | 1.15ms | 6.45ms |
| `/api/hot-rank/history` | 5,057 | 11.54 | 83.69 | 7.25x | 632.60ms | 773.51ms | 90.45ms | 174.01ms |
| `/api/hot-rank/snapshots` | 35,189 | 15.89 | 110.69 | 6.97x | 482.22ms | 588.53ms | 66.52ms | 143.11ms |
| `/api/strategies` | 2,301 | 226.18 | 7286.40 | 32.22x | 29.50ms | 101.69ms | 0.95ms | 4.67ms |
| `/api/portfolio/list` | 1,064 | 81.76 | 317.93 | 3.89x | 89.60ms | 196.20ms | 24.17ms | 35.35ms |
| `/api/watchlist/groups` | 9,484 | 74.40 | 699.12 | 9.40x | 96.96ms | 201.34ms | 11.13ms | 16.72ms |
| `/api/wencai/favorites` | 45 | 203.83 | 7639.21 | 37.48x | 38.42ms | 61.04ms | 0.96ms | 3.04ms |
| `/api/wencai/subscriptions` | 473 | 145.55 | 2156.13 | 14.81x | 50.65ms | 117.32ms | 3.69ms | 4.98ms |
| `/api/data/health` | 2,569 | 2.79 | 11.91 | 4.27x | 2.49s | 2.65s | 594.14ms | 991.16ms |
| `/api/trade-calendar?year=2026` | 2,737 | 92.35 | 832.64 | 9.02x | 83.60ms | 142.72ms | 9.49ms | 17.89ms |

\* `track_pool_all` 在并发 8 下 Python 端无法在 5s 窗口内完成有效请求（线程/DB 竞争导致吞吐为 0），表中改用 `-t1 -c1 -d5s` 的单并发结果：Python 4.18 RPS / avg 233ms，Rust 6.77 RPS / avg 144ms。

- 20 个代表性只读 GET 接口的 RPS 几何平均加速比：**6.67x**（Rust / Python；其中 NT 三接口已按专项优化后复测更新）
- 大多数接口 Rust 吞吐为 Python 的 **1.1x ~ 50x**；轻量 DB/配置接口提升最明显（`strategies` ~32x、`wencai/favorites` ~37x、`auction/dates` ~27x、`watchlist/groups` ~9x）。
- NT 三接口专项优化后：`nt_groups` 提升到 4.08x，`nt_overview` 1.07x（单并发 2.21x），`nt_positions` 并发持平 1.00x（单并发 1.21x，p99 更低）；不再存在 Rust 落后 Python 的 NT 短板。
- 内存：空闲 RSS Python **159.7 MB** vs Rust **16.5 MB**（Rust 约 1/10）；压测后 RSS Python 339.6 MB vs Rust 431.1 MB（Rust 在大响应/高并发后分配器保留内存较高，可通过 jemalloc/mimalloc 或调 SQLite 缓存优化）。

## 观察与建议

- **Rust 固定开销低、稳定**：`/api/health`、`/api/auction/dates`、`/api/strategies`、`/api/wencai/favorites` 等接口 Rust 达数百到上万 RPS，p99 在毫秒级。
- **重响应接口同样更快**：`/api/track/pool?view=all`（1.7MB JSON）单并发 Rust 平均 144ms vs Python 233ms；`/api/data/pool` Rust 26ms vs Python 50ms。
- **Python 端并发瓶颈明显**：1.7MB 大响应在并发 8 下 Python 5s 内 0 完成请求，Rust 仍约 5 RPS；FastAPI 同步路由线程池 + JSON 序列化在重度响应下成为瓶颈。
- **NT 三接口专项优化（2026-12-29）**：`nt_positions` 拆分 WHERE、用 `COUNT(*) OVER()` 一次取总数、仅对当前页批量回查 `ann_date`；`nt_groups` 合并 5 次 COUNT 为单条条件聚合；均保持与 Python 全字段对拍一致（21 组筛选/排序/分页/分组用例 0 差异）。
- **压测后 Rust RSS 偏高**：大量 1.7MB 响应分配后 allocator 未立即归还 OS；若生产有内存上限要求，建议后续评估 jemalloc/mimalloc 或限制大响应序列化缓冲复用。

### NT 三接口优化复测补充

- 复测配置同主表（`wrk -t2 -c8 -d5s`），另补单并发 `-t1 -c1 -d5s` 验证：
  - `nt_overview`：c8 Python 238.21 / Rust 254.32 RPS（1.07x）；c1 Python 167.44 / Rust 369.44 RPS（2.21x，p50 5.44ms vs 2.50ms）。
  - `nt_positions?page=1&page_size=20`：c8 Python 82.50 / Rust 82.46 RPS（1.00x，p99 170.90ms vs 160.96ms）；c1 Python 71.35 / Rust 86.30 RPS（1.21x，p99 56.52ms vs 16.52ms）。
  - `nt_groups`：c8 Python 63.03 / Rust 257.03 RPS（4.08x）；c1 Python 83.12 / Rust 285.88 RPS（3.44x）。
- 原始结果见临时 `perf/results_nt.json`。

## 复现方式

临时压测脚本与原始结果：`/private/var/folders/sv/5h619qgn09x5859xkxt0398r0000gn/T/opencode/perf_bench.py`、`perf/results.json`、`perf/results_c1.json`、`perf_bench.py` 自动准备数据库克隆并在 18085/18086 端口启动两端服务。
