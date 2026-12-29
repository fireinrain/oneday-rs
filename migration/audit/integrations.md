# 外部集成、缓存、任务与调度审计

## 外部 HTTP / 数据源
| 模块 | 作用 | 原实现 | Rust 方案 |
|---|---|---|---|
| fetcher.py | 涨停/炸板/跌停池、股票列表、日K（腾讯/东财）、两市成交额、交易日历、Snapshot | akshare + requests + 腾讯 | reqwest 直连对应公开 HTTP；重试上限 2（env `STOCK_FETCH_RETRY`，硬上限 3，非幂等不重试） |
| thsdsource.py | 同花顺历史涨跌停池/人气榜/日K兜底/异动 | thsdk 2.0.2（闭源原生） | `hithink-finance-rs 0.1.1` 访问同花顺公开 Fuyao REST（API Key `HITHINK_FINANCE_API_KEY`）；真实 Key 在线验收通过（三池/历史K/人气榜/异动）；无 Key 保持 unavailable/503；行业映射仍走东财 f100，差异见 Q-002 |
| （新增备用源） | A 股日K备用抓取 | 腾讯 fqkline + 同花顺 thsdk | 新增 `src/tdx.rs`：`rustdx-complete 1.17.0` TCP（腾讯 newfqkline→Fuyao→通达信），`spawn_blocking`+超时，`TDX_*`/`[tdx]` 配置；真实网络 600000 8行验证通过 |
| data/rank_fetcher.py, market_live.py | 全网热榜（同花顺/东财/淘股吧）、实时行情、涨跌停变化 | requests + HTML 解析 | reqwest + regex/字符串解析 |
| fundflow.py | 板块资金流（东财 push2delay、财联社降级、同花顺） | requests | reqwest；保留 25s 预算、3 次熔断、300s 冷却、last_good 缓存与降级；行业源见 Q-002 |
| auction_logic.py | 集合竞价 AQS 评分 | 纯计算 + 东财/腾讯快照 | 纯 Rust 计算 + reqwest |
| usmarket.py / crypto.py | 美股指数/热门股、加密行情（CoinLore/Gate 等） | requests + Redis last_good | reqwest + Redis last_good（失败回退） |
| cb_fetcher.py | 可转债列表/日线、放量扫描 | akshare/东财 | reqwest |
| nationaltm/* | 国家队持仓（季报/十大流通股东）、历史成本、监控 | akshare/东财/巨潮等 + 本地分析 | reqwest + 本地分析；支持 `NATIONALTM_MOCK` |
| wencai.py | 问财选股查询/订阅上游 | pywencai-fix（pywencai 0.13.1 协议） | `wencai-rs 0.1.2`（MIT，公开网页查询协议：hexin-v/会话/robot+getDataList/分页/排序）；`WENCAI_*` 配置兼容；真实匿名在线查询已验证，受限问句仍需 `WENCAI_COOKIE` |
| report.py | 每日报告读取（本地 `stock-report` markdown，回落 GitHub） | 文件系统 + GitHub API | 文件系统 + reqwest（`GITHUB_TOKEN`/`STOCK_REPORT_REPO`、`GITHUB_REPO`/`GITHUB_BRANCH`） |
| xuanxue | 玄学日历/预测 | vendored lunar-python 1.4.8 | 自实现农历/干支/节气算法（以 Python 输出为 oracle 做 golden tests） |

## 后台调度（scheduler.py）
- 主日更：交易日（trade_calendar 或工作日兜底）15:25 Asia/Shanghai；步骤：ensure_pool_date → light steps → kline refresh → portfolio refresh → market klines → track refresh/purge → pick_perf reconcile → year stats → WAL checkpoint → health → meta `fetch:daily:<date>`；失败每 900s 重试，最多 3 次。
- 热榜：09:55–22:30 每 25 分钟采集；每日 prune `hot_rank_snapshot` 与 `call_auction_snapshot`（`hot_rank.keep_days`，默认 90；<=0 不清理）。
- 代理池刷新：每 6h。
- 历史年度回补：轮询 meta `history_backfill` 每 5s；`BF_YEAR_FROM=2008`。
- 可转债补扫：每日 01:00 后。
- 国家队增量同步：02:00–02:05。
- 集合竞价采集：09:26–09:29 每 20s。
- 注意：多实例部署时调度器会重复执行（原实现亦无分布式锁）；迁移到多副本前需外部选主/禁用标志（NEEDS_CONFIRMATION）。

## 进程内后台任务
`/api/pick`, `/api/backtest`, `/api/pick-perf/run`, `/api/game/new`, `/api/track/refresh`, `/api/data/backup`, `/api/data/fetch`, `/api/data/kline/backfill`, `/api/backfill/daily-run`, `/api/nt/sync*` 等提交任务返回 `task_id`，前端轮询。保持 `TaskManager` 2h TTL 与轮询接口契约。

## Redis 使用点
- `app/cache.py`：`@cached` 接口缓存、`cache_get_or_set`、`invalidate_prefix`。
- `usmarket.py` / `crypto.py`：`{usmarket|crypto}:last_good` 快照兜底。
- `proxy_pool.py`：代理池存储/读取。
Rust 统一通过 `AppCache`（Redis 原协议 + 降级）访问。

## 文件系统
- `data/`：SQLite 库、缓存、`data/others` CSV。
- `stock-report/`：Markdown 日报（2026 年等）。
- 备份产物目录：临时的快照 + zip，启动清空；镜像打包下载。
- `web/vite-app/dist`：前端构建产物（`WEB_DIST` 覆盖）。
