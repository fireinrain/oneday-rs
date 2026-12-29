# portfolio 模块迁移记录（组合模拟）

## 覆盖 API（8 条，全部 `portfolio:write`）
`POST /api/portfolio/new`、`GET /api/portfolio/list`、`GET /api/portfolio/search`、
`GET|PUT|DELETE /api/portfolio/{pid}`、`POST /api/portfolio/{pid}/trade`、`POST /api/portfolio/{pid}/refresh`。

## 实现
- `store.rs`：portfolio / portfolio_position / portfolio_trade / portfolio_nav 的 SQL（含事务删除、白名单列更新、upsert）。
- `service.rs`：`clean_name`(30 字)、`kind_of`(场内基金)、`symbol`、腾讯名称补全与 smartbox 搜索、
  K 线读取（缺失时用 `store::ensure_kline_tx` 补腾讯 newfqkline）、成交价/股数解析、
  佣金万2.5 + 印花税 0.05%（仅股票卖出）、持仓估值、`metrics`（净值/总盈亏/收益率/最大回撤/已实现/未实现/胜率）、
  `snapshot`（含持仓权重与净值曲线）。
- `routes.rs`：8 条路由；分页 `pages = max(1, ceil(total/page_size))`，page/page_size 边界 `clamp` 与源一致。
- 交易流程：现金不足/持仓不足的错误文案与源逐字一致；买入按加权成本、卖出计算已实现盈亏并更新 `realized`；
  每笔成交按成交日收盘价估算持仓市值写入 `portfolio_nav`。

## 缓存
无 `@cached`。

## 调度/集成导出
- 日更会用到的组合刷新逻辑在主 `scheduler.rs` 中实现（`_refresh_portfolios`），本模块暴露的是 HTTP 层。
- 集成需求：`stock_list` 的增量更新来自 data_admin 模块（`ensure_stock_list`）；此处只读表并在缺失时回退腾讯行情名称。

## 测试
- `cargo test portfolio`：7 个单元测试通过（基金/股票分类、代码前缀、名称截断、股数/金额规则、费用、Unicode 转义、指标计算）。
- 冒烟（隔离 DB 副本）：新建组合、买入失败文案（现金不足）、卖出失败文案（持仓不足）、列表分页、搜索、改名、刷新、删除、详情 404 全部符合源语义。

## 差异 / 待确认
- `_lookup_name` 不再调用 `ensure_stock_list()`（数据抓取属于 data_admin）；本地股票池缺失时用腾讯行情名称兜底。
- 舍入已统一为 `common::py_round`（Python 银行家舍入）。

## HTTP 场景对拍（2026-12-24 晚，11 步 0 差异）
`POST /new`（capital=1000000）→ `PUT /{pid}` 改名 → 买入 600519 100 股（指定价）→ 买入 000001 100 股（默认收盘价）→
卖出 600519 100 股 → 非法 side 400 → `POST /{pid}/refresh` → `GET /{pid}` → `GET /list` → `DELETE /{pid}` → 删除后 404，
响应全字段（含手续费、已实现盈亏、快照）与 Python TestClient 一致。全仓舍入统一为 `common::py_round`。


## 2026-12-28 最新 Python `bd971dc0` 对齐
- `symbol` 对北交所返回空串（移除 bj 前缀）；`smartbox/search` 跳过 BJ；`valid_code` 6 位校验后拒绝 BJ；`portfolio/store` 读写路径 drop/拒绝 BJ。

## 2026-12-29 性能优化
- `search_stock_list` 移除重复内存北交所过滤；`get_positions`/`get_trades` 将北交所条件下推 SQL，避免全量行复制。
