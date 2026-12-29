# watch 模块迁移记录（watchlist / zengzt / cb_volume / usmarket / crypto）

## 覆盖 API（18 条）
- watchlist（13）：`GET/POST/DELETE /api/watchlist`、`POST /api/watchlist/import`、`DELETE /api/watchlist/{wid}`、
  `PUT /api/watchlist/{wid}/alerts`、`GET /api/watchlist/quote`、`GET/POST /api/watchlist/groups`、
  `PUT/DELETE /api/watchlist/groups/{gid}`、`POST /api/watchlist/groups/{gid}/items`、
  `DELETE /api/watchlist/groups/{gid}/items/{wid}`
- zengzt（1）：`GET /api/zengzt/pool`
- cb_volume（2）：`GET /api/cb-volume/pool`、`POST /api/cb-volume/backfill`
- usmarket（1）：`GET /api/us-market/snapshot`
- crypto（1）：`GET /api/crypto/snapshot`

全部要求 `watchlist:write`（与 main.py 挂载依赖一致），由 `AuthUser::require_perm` 在 handler 首行检查。

## 代码结构
- `src/modules/watch/mod.rs`：子路由合并、`market_status()`。
- `watchlist.rs`：13 条路由 + 自选/分组 store SQL + `kline_recent_ma_pct` / `_range_data`（Redis `watchlist:rangedata:{code}` TTL 3600）。
- `quotes.rs`：腾讯 `qt.gtimg.cn` 批量行情（`_tx_symbol/_tx_raw/_tx_num`、`fetch_quotes`、`fetch_quotes_full`）。
- `zengzt.rs`：炸板池滚动观察（`@cached(ttl=300)`，ns `api:zengzt`，func `pool`，kwargs `{}`）。
- `cb_fetcher.rs` + `cb_volume.rs`：可转债放量检测（东财 clist、腾讯/东财日 K、12 并发、meta 标记）与观察池。
- `usmarket.rs` + `us_tickers.rs`：312 只代表股名单原样迁移；Redis `usmarket:last_good`（TTL 7 天）。
- `crypto.rs`：CoinLore + Gate.io 价格覆盖层；Redis `crypto:last_good`（TTL 7 天）。

## 缓存
| 接口 | ns / func | TTL | kwargs |
|---|---|---|---|
| GET /api/watchlist/quote | api:watchlist / quote | 5 | `{"codes": <原样查询串>}` |
| GET /api/zengzt/pool | api:zengzt / pool | 300 | `{}` |
| GET /api/cb-volume/pool | api:cb_volume / pool | 300 | `{}` |
| GET /api/us-market/snapshot | api:usmarket / snapshot | 15 | `{}` |
| GET /api/crypto/snapshot | api:crypto / snapshot | 15 | `{}` |

`POST /api/cb-volume/backfill` 成功后 `invalidate_prefix("api:cb_volume")`（与源一致）。

## 调度/集成导出
- 可转债凌晨补扫：`cb_fetcher::rescan(state, days)` → `{status, detected, saved}`（对应 `cb_fetcher.rescan`，调度器 01:00 使用）。
- `cb_fetcher::backfill(state, days, force, init)` → 与源 `backfill` 相同的返回字段。
- `cb_volume::{save_pool, prune}` 供调度/补扫复用。
- 代理池刷新（原 `proxy_pool`）：见下文「HTTP 全字段对拍」— 已补 `src/proxy_pool.rs`；watchlist 行情不依赖代理，`state.http` 已 no_proxy。

## 测试
- `cargo test watch`：16 个单元测试通过（腾讯代码前缀/字段容错、美股字段解析、312 只名单唯一、加密数值/涨跌额反推/Gate 覆盖/全球概览、可转债中位数、槽位标签）。
- 手工冒烟（隔离 DB 副本 /tmp，注入了测试会话）：
  - `GET /api/watchlist`、`/groups`、`/zengzt/pool`、`/cb-volume/pool`、`/us-market/snapshot`、`/crypto/snapshot`、`/watchlist/quote`、`?with_pct=true` 全部 200 且结构正确。
  - 写路径：新增自选、非法 code 400、提醒、建组、关联、批量导入（含非法行）、批量删除、删组、404、路径参数非法 422。

## oracle 对拍（3 个端点，0 差异）
同一 DB 副本上比较 Rust HTTP 输出与 Python 路由函数（Redis 不可用时源缓存自动直查）：
`GET /api/zengzt/pool` ↔ `zengzt.pool()`、`GET /api/watchlist/groups` ↔ `watchlist.list_groups()`、
`GET /api/cb-volume/pool` ↔ `cb_volume.pool()`。全字段比对 **diffs = 0**。

## HTTP 全字段对拍（2026-12-24）
同一 DB 副本上比较 Python FastAPI TestClient 与 Rust axum HTTP 输出（携带管理员令牌）：
`/api/watchlist?with_quote=false&with_pct=false`、`/watchlist/groups`、`/watchlist/quote?codes=600519`、
`/api/zengzt/pool`、`/api/cb-volume/pool`、`/api/us-market/snapshot`、`/api/crypto/snapshot`：
- 确定性端点 **0 差异**；
- 美股/加密货币快照业务结构一致，仅 `updated_at`（美股腾讯行情时间）与 `market_cap`（Gate 实时价 × 流通量末位）
  随两次请求间隔的上游数据刷新不同（实时数据噪声，非代码差异）。
- 代理池：已补 `src/proxy_pool.rs`（6h 刷新、Redis `proxy_pool:socks5_cn`、socks5h 出口），
  `main.rs` 启动加载、`scheduler::proxy_loop` 定时刷新。
- 全仓舍入统一为 `common::py_round`（Python 银行家舍入）。

## 差异 / 待确认
- 可转债 universe 的 akshare（东财 datacenter-web）与同花顺兜底在 Rust 侧未实现：仅东财 clist 主源，失败时返回空池并保留错误文案（对应 NEEDS_CONFIRMATION Q-002）。
- 美股行情名称字段若上游不声明 GBK charset，可能显示乱码（reqwest 无 encoding_rs 直接依赖）。
- `_range_data` 的日 K 补抓使用腾讯 `newfqkline`（兼容旧 fqkline，成交额/换手率/成交量量纲已对齐 Python），失败后 Fuyao/通达信兜底。
- 实时行情字段（美股 `updated_at`、加密货币 `market_cap`）随上游刷新，瞬时差异不属于迁移差异。

## 写接口 HTTP 场景对拍（2026-12-24 晚，14 步 0 差异）
`POST /api/watchlist`（新增/重复幂等/非法 code 400）、`PUT /{wid}/alerts`、`POST/GET/PUT/DELETE /api/watchlist/groups*`、
`POST /api/watchlist/groups/{gid}/items`、`DELETE /api/watchlist/groups/{gid}/items/{wid}`、`POST /api/watchlist/import`、
`DELETE /api/watchlist/{wid}`、`DELETE /api/watchlist`（ids 批删）全部与源一致。
- `POST /api/cb-volume/backfill`：补上东财 datacenter-web 兜底源后，场景对拍 **0 差异**：
  `POST /api/cb-volume/backfill?days=10` → 两边均 `{status:"ok", date:"20261224", detected:117, saved:117}`，
  落库 `cb_volume_pool` 行集合与源完全一致；`days=abc` 422 已对齐。
  实现细节：
  - `fetch_universe` 顺序：东财 clist（`16.push2.eastmoney.com`）→ 东财 datacenter-web
    （`https://datacenter-web.eastmoney.com/api/data/v1/get`，`reportName=RPT_BOND_CB_LIST`、
    `pageSize=500`、`sortColumns=PUBLIC_START_DATE&sortTypes=-1`、`quoteColumns` 与 akshare
    `bond_zh_cov` 相同）→ 同花顺兜底（Rust 无 thsdk，仍为 Q-002）。
  - `universe_from_datacenter` 与源 `_universe_from_akshare` 同过滤：代码 11/12 开头、有正股代码、
    `LISTING_DATE` 已上市、`CURRENT_BOND_PRICE` 非数值/`"-"` 时保留（akshare 转 NaN，`NaN <= 0`
    为 False），数值且 ≤0 才剔除；`market = 1 if code.starts_with("11") else 0`、
    `stock_market = 1 if stock.starts_with("6") else 0`、`list_date` 取 `YYYY-MM-DD`。
  - 本机实测：clist 域名 000 不可达，datacenter-web 可达；东财 push2his 不可达时退化为仅腾讯日 K，
    两边检测结果仍一致（117）。


## 2026-12-28 最新 Python `bd971dc0` 对齐
- 自选列表前批量 `sync_adj_factors` 并共享因子序列 `series_map`；`range_data` 缓存 key 带因子签名（`latest_date.latest_factor`，空序列 `0`），补齐缺失 K 线后重载因子重算 key，仅至少一个 `pct_*` 非空才缓存 3600s。
- `list_watchlist`/`quotes`/`cb_fetcher` 过滤北交所；`tx_symbol` 对北交所返回空串并修复 92 前缀误判；可转债列表排除北交所正股。

## 2026-12-29 性能优化
- `list_all` 与 `list_groups_impl` 的北交所过滤下推 SQL（`non_bj_sql_condition`），移除查询后的整表 `drop_bj_rows` 复制。
