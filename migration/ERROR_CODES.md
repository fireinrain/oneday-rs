# 统一错误码设计（Q-014）

> 目标：在不改变既有 API 契约（Python `app/responses.py` 的统一信封与 FastAPI 状态码）的前提下，
> 把 Rust 侧所有错误构造、上游 HTTP 错误文案、错误码常量集中管理，消除各模块自行拼状态码/上游错误文本的差异。
> 实现位于 `src/error.rs`。

## 1. 契约约束

- 成功：HTTP 200，`{ "code": 0, "message": "ok", "data": ... }`（分页/自定义成功消息同理）。
- 失败：HTTP 状态码 `S`，`{ "code": S, "message": "...", "data": null }`。
  **错误码 `code` 与 HTTP 状态码保持 1:1**，不新增第二套业务码，确保与 Python 源及既有前端判断完全兼容。
- 未处理异常（`AppError::Db / Io / Json / HttpReq / Other`）：统一 HTTP 500、`code=500`、
  `message="服务器内部错误"`，内部细节只写日志（不返回给客户端）。
- 显式业务 `HTTPException(500, detail)`（如玄学「预测失败」）保留原始 detail 文本（与 Python 一致）。

## 2. 统一错误码表（`error::ErrorCode`）

| 枚举 | HTTP / 信封 code | 名称 | 典型场景 |
|---|---:|---|---|
| `Success` | 0 | `SUCCESS` | 成功信封 |
| `BadRequest` | 400 | `BAD_REQUEST` | 业务参数拒绝（如北交所代码、非 SQLite 文件备份） |
| `Unauthorized` | 401 | `UNAUTHORIZED` | 全站登录门禁、登录失败 |
| `Forbidden` | 403 | `FORBIDDEN` | 权限不足 |
| `NotFound` | 404 | `NOT_FOUND` | 资源/任务不存在 |
| `MethodNotAllowed` | 405 | `METHOD_NOT_ALLOWED` | 代理方法不允许 |
| `Conflict` | 409 | `CONFLICT` | 迁移中清理、任务冲突 |
| `PayloadTooLarge` | 413 | `PAYLOAD_TOO_LARGE` | 代理请求体过大 |
| `UnprocessableEntity` | 422 | `UNPROCESSABLE_ENTITY` | Pydantic/FastAPI 参数校验失败 |
| `TooManyRequests` | 429 | `TOO_MANY_REQUESTS` | 登录限流、任务队列已满 |
| `InternalError` | 500 | `INTERNAL_ERROR` | 未处理异常/显式内部错误 |
| `BadGateway` | 502 | `BAD_GATEWAY` | 外部上游获取/解析失败（含第三方业务失败） |
| `ServiceUnavailable` | 503 | `SERVICE_UNAVAILABLE` | 数据源不可用/未配置 Key、数据库不可用、服务关闭中 |

`ErrorCode::code()` 返回信封/HTTP 数值，`ErrorCode::http_status()` 返回 `axum::http::StatusCode`，
`ErrorCode::name()` 为稳定英文名（用于日志/诊断；不改变响应体字段）。

## 3. 构造器约定（全部集中在 `src/error.rs`）

| 构造器 | 结果码 | 说明 |
|---|---|---|
| `AppError::bad_request(msg)` | 400 | 兼容 FastAPI `HTTPException(400)` |
| `AppError::unauthorized(msg)` | 401 | |
| `AppError::forbidden(msg)` | 403 | |
| `AppError::not_found(msg)` | 404 | |
| `AppError::method_not_allowed(msg)` | 405 | |
| `AppError::conflict(msg)` | 409 | |
| `AppError::payload_too_large(msg)` | 413 | |
| `AppError::unprocessable(msg)` | 422 | Pydantic 文案由 `extract.rs` 统一生成 |
| `AppError::too_many_requests(msg)` | 429 | |
| `AppError::internal(msg)` | 500 | 显式内部错误 detail |
| `AppError::bad_gateway(msg)` | 502 | 需要自定义完整文案时使用 |
| `AppError::upstream(prefix, detail)` | 502 | 统一 `"{prefix}: {detail}"`；detail 为空时只保留 prefix |
| `AppError::upstream_reqwest(prefix, &err)` | 502 | 自动用 `format_reqwest_error` 规范化 reqwest 错误 |
| `AppError::service_unavailable(msg)` | 503 | |
| `AppError::source_unavailable(source)` | 503 | 统一 `"{source}数据源不可用"` |

## 4. 上游 HTTP 错误文案统一规则（`format_reqwest_error`）

1. **带 HTTP 状态的错误**（`error_for_status()` / 上游 4xx/5xx）：
   与 Python `requests.Response.raise_for_status()` 完全一致：
   `"{status} {Client|Server} Error: {reason} for url: {url}"`
   - 4xx → `Client Error`，其余（5xx）→ `Server Error`；
   - `reason` 取状态码标准短语（如 501 → `Not Implemented`），无短语时为空字符串；
   - `requests_http_error(status, url)` 可供所有自行检查 `response.status()` 的模块复用
     （`indices.rs`、`nationaltm/fetch.rs`、`proxy_pool.rs`、`report/mod.rs` 等）。
2. **传输层错误**（无状态码）按稳定类别输出，避免 reqwest 版本英文文案/URL 查询串差异：
   - 超时 → `请求超时: {url?}`
   - 连接失败 → `连接失败: {url?}`
   - 响应体读取/JSON 解码 → `响应解析失败: {url?}`
   - 其余 → `请求失败: {url?}`
3. **业务前缀**由调用方以 `AppError::upstream(prefix, detail)` 统一拼成 `"{prefix}: {detail}"`；
   各模块保持 Python 源的业务前缀（如 `财联社电报获取失败`、`东财盘口异动获取失败`、
   `同花顺人气榜获取失败`、`GitHub API 获取失败` 等），不重复嵌套同一前缀。
4. **源码依据**：`src/error.rs` 单测覆盖码表、构造器、requests 风格文本、reqwest 状态/连接错误规范化；
   `src/modules/hot_rank/indices.rs` 的 `requests_http_error` 作为兼容导出委托到统一实现。

## 5. 接入范围

- `error.rs`：`ErrorCode`、全部构造器、`format_reqwest_error`、`requests_http_error`、统一信封输出。
- 直接外部 HTTP 帮助函数已统一调用 `format_reqwest_error` / `requests_http_error`：
  `auction/upstream.rs`、`hot_rank/{rank,indices,sentiment}.rs`、`fundflow/mod.rs`、
  `live/market_live.rs`、`watch/cb_fetcher.rs`、`proxy_pool.rs`、`report/mod.rs`、
  `nationaltm/fetch.rs`、`thsdsource.rs`、`live/mod.rs`（同花顺 Fuyao 适配）。
- 模块内状态码构造改用命名构造器（`internal` / `service_unavailable` / `too_many_requests` /
  `payload_too_large` / `method_not_allowed` / `source_unavailable` 等），仅 `wencai` 上游映射
  保留原有动态 `mapped.status`（其状态来自 Python 业务映射且均为已登记码）。
- 模块文档中记录的业务错误消息前缀与 Python 源保持一致；底层传输错误统一按第 4 节规则输出。
