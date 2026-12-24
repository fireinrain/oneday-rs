# Depends / 认证 / 中间件依赖图

## 认证解析
```
HTTP Authorization header (Bearer <token> 或裸 token)
  -> security.read_token
  -> resolve_token:
       1) 常量时间比较 LEGACY_TOKEN = sha256("ffs::admin::{ADMIN_EMAIL}::{ADMIN_PASSWORD}") -> 虚拟 super_admin (id=0)
       2) auth_session WHERE token_hash = sha256(token)
          - 不存在 / expires_at <= now(Asia/Shanghai) -> None
          - 关联 users 记录 status == "active" -> Principal(role, permissions, display_name)
  -> 401 "需要登录" / 403 "权限不足"
```

## 路由权限挂载（main.py）
| Router | 依赖 | 说明 |
|---|---|---|
| auth | 无 | login/logout/me 自行读取 header |
| review | 无 | 公开 |
| strategy.public_router | 无 | `GET /api/stock/{code}/kline` 公开只读 |
| strategy.router | `pick:run` | strategies/pick/backtest/pick-perf 全部 |
| data.router | `data:read` | 数据管理全部（含写/备份/抓取） |
| track.router | `data:write` | 全部 |
| backfill_admin.router | `data:write` | 全部 |
| fundflow.router | 无（公开）；`fetch`/`import` handler 内 `Depends(require_data_write)` | 读公开、写 `data:write` |
| indices.router | 无 | 公开 |
| sentiment.router | 无 | 公开 |
| game.router | `game:play` | 全部 |
| portfolio.router | `portfolio:write` | 全部 |
| hot_rank.router | 无 | 公开 |
| live.router | 无 | 公开 |
| nationaltm.router | 无（公开读）；sync/sync-incremental/sync-test-data/history-trace/repair/reanalyze handler 内 `Depends(require_data_write)` | 写 `data:write` |
| watchlist/zengzt/cb_volume/usmarket/crypto.router | `watchlist:write` | 全部 |
| diary.router | `diary:write` | 全部 |
| report.router | `reports:read` | 全部 |
| auction.router | `data:read` | GET snapshot/dates/history/validation |
| auction.write_router | `data:write` | POST capture |
| users.router | `super_admin` (`user:manage`) | 全部 |
| xuanxue.router | 无 | 公开 |

## Rust 映射
- `AuthUser` extractor（见 `src/security.rs`）解析并校验 token；`require_perm(perm)` 在 handler 入口调用（读接口也要求登录时）。
- `MaybeAuthUser` 用于 `/api/auth/me`（不报 401）。
- `users` 全部 route 首先 `require_perm("user:manage")`。
- 无全局认证/限流中间件；全局层：`SetRequestIdLayer` → `PropagateRequestIdLayer` → `TraceLayer` → `CompressionLayer` → `CorsLayer(Any)` → `TimeoutLayer(300s)` → `DefaultBodyLimit(16MiB)` → `CatchPanicLayer`（panic → 500 信封）。

## 异常映射
- `AppError::Http(status, msg)` → `{code: status, message: msg, data: null}`。
- 未映射错误（DB/IO/HTTP 等）→ 日志记录错误链，响应 500 `"服务器内部错误"`，不泄露内部细节。
- Query/JSON/Path 提取失败 → 422 `{code:422, message:"query|body|path: ...", data:null}`。
- 未匹配 `/api/*` → 404 统一信封 `"Not Found"`；非 `/api` 路径回落 SPA `index.html`。
