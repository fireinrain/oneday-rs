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
- 同花顺两个接口：Rust 无 thsdk，按源「thsdk 不可用时返回 503」分支返回
  `503 同花顺数据源不可用`（Q-002 已记录）。

## 缓存
见上；Redis 不可用时降级直查。

## 调度/集成导出
- `market_live::fetch_yesterday_zt` 供日更「昨涨停表现落库」使用。
- `store::{yesterday_zt_perf_exists, save_yesterday_zt_perf}` 供日更写入。

## 测试
- `cargo test live`：7 个单元测试通过（SHA-1 已知向量、签名、异动类型、复合涨幅解析、
  价格还原、整型/日期校验）。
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
`/ths/changes`、`/ths/popularity` 全部 **0 差异**（`/ths/*` 两边同为 503「同花顺数据源不可用」）。
对拍发现并修复：`/api/live/changes` 的 `pct` 在 `.5` 边界舍入差异（`2.73` vs `2.74`），
`live/market_live.rs` 改为 `common::py_round`（全仓其它模块同步替换）。

## 差异 / 待确认
- 同花顺异动/人气榜依赖闭源 thsdk，Rust 侧不可用 → 固定 503（Q-002）。
- 实时行情/电报随上游变化，对拍时瞬时数据可能不同。

## 校验对齐（2026-12-24 晚）
- `category`、`date` 使用 Pydantic pattern 文案；`filter_st` 改为严格布尔解析（非法值 422）；`pages/days/limit` 使用整数区间文案；`date` 缺失返回 `date: Field required`。
- validation 场景对拍（47 步）覆盖 live 全部非法入参，0 差异。
