# live 模块迁移记录（盘面动态）

## 覆盖 API（7 条，全部公开）
`GET /api/live/telegraph`、`/changes`、`/yesterday-zt`、`/yesterday-zt/stats`、
`/yesterday-zt/detail`、`/ths/changes`、`/ths/popularity`。

## 实现
- `market_live.rs`：财联社电报（签名 参数排序→SHA1→MD5，纯 Rust SHA-1 实现并有已知向量测试；
  当日 00:00~23:59:59 窗口、翻页游标、分类 all/important/company）、东财盘口异动
  （22 类异动、ST/三板过滤、时间倒序、同票同类型当日第几次 `times` 在截断前计算）、
  东财昨日涨停表现（7 日自然日回退、价格 /1000 还原、腾讯高开比补全）。
- `store.rs`：`yesterday_zt_perf` 落库/读取/按日聚合统计。
- `mod.rs`：7 条路由；查询参数 pattern/ge/le 校验（非法 → 422）；缓存 ns `api:live`
  （telegraph 30s、changes 15s、yesterday-zt 60s、stats 600s、detail 300s、ths 60/300s），
  kwargs 使用 Python 形参名（`change_type`/`filter_st`/`limit` 等）。
- 同花顺两个接口：通过 `src/thsdsource.rs` + `hithink-finance-rs 0.1.1` 访问 Fuyao 公开 REST；
  未配置 `HITHINK_FINANCE_API_KEY`（或 `[ths].api_key`）时保持原降级 `503 同花顺数据源不可用`。
  - `/api/live/ths/popularity` → `special_data_hot_stock_list`（24h 日榜，过滤北交所；上游单次最多 100 条）；缓存 300s。
  - `/api/live/ths/changes` → `special_data_anomaly_analysis_list`（个股异动解读适配：`title=analysis_content`、`main_title/type=tag_name`、`codes=[{code,name}]`、`news_title=keyword_list.join("、")`、`published_at/time` 取响应 `timestamp` 东八区时间）；缓存 60s，附 `n=market_status()`。

## 缓存
见上；Redis 不可用时降级直查。

## 调度/集成导出
- `market_live::fetch_yesterday_zt` 供日更「昨涨停表现落库」使用。
- `store::{yesterday_zt_perf_exists, save_yesterday_zt_perf}` 供日更写入。

## 测试
- `cargo test live`：7 个单元测试 + 新增 `ths_routes_use_fuyao_and_degrade_when_key_missing`
  （本地 mock Fuyao：人气榜/异动映射成功、非法 limit 422、无 Key 503）。
- `cargo test thsdsource`：5 个测试通过（代码映射/时间辅助；K线/人气榜/异动解析与北交所过滤；
  三池分页回补字段与 `ensure_history` 标记/force；腾讯空响应回退 Fuyao；旧日期 `ensure_pool_date`
  使用 Fuyao 历史池、无 Key unavailable）。
- 冒烟（隔离 DB 副本 + 真实外网）：changes 852 条（limit 截断、times 正确）、
  非法 type 422、yesterday-zt 实时池（含 open_ratio）、stats 聚合、detail 明细与非法日期 422、
  ths 503；telegraph 财联社真实响应（当日窗口内无新条目时 items 为空，与源逻辑一致）。

## oracle 对拍（2 个端点，0 差异）
同一 DB 副本比较 Rust HTTP 与 Python 路由函数：
`/api/live/yesterday-zt/stats?days=5` ↔ `yesterday_zt_stats(5)`、
`/api/live/yesterday-zt/detail?date=20261203` ↔ `yesterday_zt_detail("20261203")`。全字段比对 **diffs = 0**。

## HTTP 全字段对拍（2026-12-24，7 个端点）
同一 DB 副本上比较 Python FastAPI TestClient 与 Rust axum HTTP 输出（携带管理员令牌）：
`/api/live/telegraph`、`/changes`、`/yesterday-zt`、`/yesterday-zt/stats`、`/yesterday-zt/detail`、
`/ths/changes`、`/ths/popularity` 全部 **0 差异**（当时 `/ths/*` 两边同为 503「同花顺数据源不可用」；现已接入 Fuyao，离线 mock 契约见上）。
对拍发现并修复：`/api/live/changes` 的 `pct` 在 `.5` 边界舍入差异（`2.73` vs `2.74`），
`live/market_live.rs` 改为 `common::py_round`（全仓其它模块同步替换）。

## 差异 / 待确认
- 同花顺 Fuyao 公开 REST 无旧 `thsdk.list_market_change_events` 的私有盘口异动流，
  `/ths/changes` 目前用 `special_data_anomaly_analysis_list`（个股异动解读）适配，
  字段语义与旧 SDK 有差异；是否接受该替代或接入其他异动源待人工确认（Q-002）。
- Fuyao 无股票行业映射接口（原 `industry_map` 未迁移），行业仍由持久表 + 东财 `f100` 补齐（`fundflow.md`）。
- Fuyao 人气榜单次最多 100 条（原接口允许 limit 到 200）；北交所过滤保留。
- 无真实 `HITHINK_FINANCE_API_KEY`，真实在线响应/配额行为待验收（Q-002）。
- 实时行情/电报随上游变化，对拍时瞬时数据可能不同。

## 校验对齐（2026-12-24 晚）
- `category`、`date` 使用 Pydantic pattern 文案；`filter_st` 改为严格布尔解析（非法值 422）；`pages/days/limit` 使用整数区间文案；`date` 缺失返回 `date: Field required`。
- validation 场景对拍（47 步）覆盖 live 全部非法入参，0 差异。


## 2026-12-29 热度代理在线验证（Q-023）
- 真实上游 `http://wzslinker.top/companys/情绪为王-01八一热榜.html` 可达（HTTP 200，约 72KB HTML）。
- Rust 真实服务在线实测：`GET /api/hot-rank/heat-list` → 200 `text/html; charset=utf-8`（约 72KB）；`GET /api/hot-rank/heat-proxy/companys/...` → 200 且 HTML 内 `/companys/` 已改写为 `/api/hot-rank/heat-proxy/companys/`；`POST /api/hot-rank/heat-proxy/companys/...` → 透传上游 405（该页面本身仅支持 GET；POST 转发/body 上限等契约由离线 mock 单测覆盖）。


## 2026-12-29 同花顺 Fuyao 真实 Key 在线验收（Q-002）
- 仅在环境变量注入真实 `HITHINK_FINANCE_API_KEY`，未写入仓库/日志：
  - `special_data_hot_stock_list(period=day, limit=5)` 真实返回 5 条（字段 heat/name/rank/rank_change/rank_trend/thscode/ticker），`popularity_rank(5)` 输出 `source=ths,total=5,first=002086(东方海洋)`。
  - `special_data_anomaly_analysis_list` 真实返回 275 条（analysis_content/tag_name/keyword_list/thscode）；`market_change_events(5)` 输出 `total=5,time=11:29,type=跌停,codes=002405,title_len=168`。
  - 语义说明：真实响应 `timestamp` 为当前快照时间，非每条事件独立发布时间；`/ths/changes` 使用个股异动解读适配，字段映射（title=analysis_content/main_title,type=tag_name/news_title=关键词/codes=[{code,name}]）保留。
