# review 模块迁移记录（复盘）

## 覆盖 API（5 / 5，均公开但受全站登录门禁约束）
- `GET /api/review/dates`（`@cached(ttl=180)`）
- `GET /api/review/overview?date=`（`@cached(ttl=300)`）
- `GET /api/review/emotion?start=&end=`（`@cached(ttl=300)`）
- `GET /api/review/ladder?date=`（`@cached(ttl=300)`）
- `GET /api/review/sector?date=&start=&end=`（无缓存）

实现：`src/modules/review.rs`（对齐 `app/routers/review.py`、`app/review/engine.py`）。

## HTTP 全字段对拍（2026-12-24）
同一 DB 副本上比较 Python FastAPI TestClient 与 Rust axum HTTP 输出（携带管理员令牌）：
5 个端点（含 `overview?date=`、`sector?date=`、`emotion?start=&end=`）全字段 **0 差异**。

对拍发现并修复：
1. `daily_overview.industries`：`Counter.most_common(15)` 的并列顺序为首次出现顺序（Python dict 插入序），
   Rust 之前用 `HashMap` + 按名称排序导致顺序不同；已改为保留首次出现顺序 + 按计数降序稳定排序。
2. `sector_board.ranking`：同上，Python `sorted(agg.values(), key=lambda z: -z["total"])` 为稳定排序，
   保留 `agg` 首次出现顺序；Rust 之前按名称 tie-break，导致排名与 `days` 错位；已改为插入序稳定排序。
3. `emotion`：源在计算前对区间内每个交易日调用 `fetcher.ensure_market_amount(d)`（异常忽略），
   否则在无成交额数据时 `amount`/`amount_chg` 为 null；已补上。
4. 缓存 key 与源 `@cached` 的 kwargs 一致：`overview` 用原始查询参数 `{"date": raw}`（缺省 `""`），
   `emotion` 用 `{"start": raw, "end": raw}`，`ladder` 用 `{"date": raw}`，而不是解析后的日期。
5. `round1` 改为 `common::py_round`（Python 银行家舍入）。

## 差异 / 待确认
- 无（合法入参下 0 差异）。
- 全站登录门禁：Python 新提交 `a9589fc8` 给 `FastAPI(dependencies=[Depends(require_login)])`；
  Rust 已在 `src/app.rs` 通过 `require_login` 中间件实现同等门禁（`/api/*` 除
  `/api/health`、`/api/ready`、`/api/docs`、`/api/openapi.json`、`/api/auth/login`、
  `/api/auth/logout`、`/api/auth/me` 外均要求登录，未登录 401「需要登录」；
  未匹配的 `/api/*` 路径由未加门禁的 404 兜底处理，与 FastAPI 一致）。
- `/api/docs`、`/api/openapi.json`：已实现（`src/modules/system.rs` + `swagger_ui.html` + 嵌入 `migration/audit/openapi.json`；Q-013 已闭环），与 Python 输出 0 差异。

## 2026-12-29 性能优化
- `daily_overview` 先取一次 `trading_dates`，当前/前一日涨停池与三池/成交额查询合并或并行执行，减少串行 SQL。
- `/api/review/dates`、`/api/review/overview` 在 Redis 协议缓存外补充进程内 30s Bytes 缓存（签名校验数据变化），返回 pre-serialized JSON Response。
