# auth / 安全模块迁移记录

## 覆盖 API（3 / 3）
`POST /api/auth/login`、`POST /api/auth/logout`、`GET /api/auth/me`（均在 `src/modules/auth.rs`，
会话与口令逻辑在 `src/security.rs`，登录限流在 `src/login_guard.rs`）。

## 与 Python 源同步的安全加固（提交 `a9589fc8` + `5fa43ec6`）
1. **全站登录门禁**（`a9589fc8`）：`src/app.rs::require_login` 中间件，`/api/*` 除
   `/api/health`、`/api/ready`、`/api/docs`、`/api/openapi.json`、`/api/auth/login`、
   `/api/auth/logout`、`/api/auth/me` 外都要求登录；未登录返回 401
   `{"code":401,"message":"需要登录","data":null}`。未匹配的 `/api/*` 由未加门禁的兜底 404 处理
   （与 FastAPI 对未命中路由不执行全局依赖一致）。
2. **旧版稳定令牌默认关闭**（`5fa43ec6`）：仅当 `[auth].allow_legacy_token=true`
   （或环境变量 `AUTH_ALLOW_LEGACY_TOKEN`）且管理员密码不是空/`admin123` 时才启用；否则启动时
   `state.legacy_token` 为空，`resolve_token` 不识别旧令牌。
3. **CORS 默认关闭**：`[cors].allow_origins`（或 `CORS_ALLOW_ORIGINS`，逗号分隔/TOML 数组）
   为空时不加 `CorsLayer`；非空时仅允许列出的来源（`allow_methods/headers = *`，不带凭证）。
   实测：默认无 `access-control-allow-origin`；配置 `http://example.com,http://foo.test`
   后允许来源回显、非法来源不回显（与 Python 一致）。
4. **登录失败限流**（`src/login_guard.rs`，对齐 `app/login_guard.py`）：
   - 固定窗口 15 分钟（`[auth].login_window_sec=900`），同 `(IP, 账号)` 5 次、同 IP 20 次
     （`login_max_fails=5`、`login_ip_max_fails=20`，可用同名大写环境变量覆盖）；
   - IP 取 `X-Forwarded-For` 第一段，否则取连接地址（`ConnectInfo<SocketAddr>`，`main.rs`
     已改为 `into_make_service_with_connect_info`）；
   - 超限返回 429「登录尝试过多，请 {wait} 秒后再试」；登录成功只清该 `(IP, 账号)` 桶，
     IP 桶保留到窗口结束；账号规范化 `trim().lower()`；失败/成功与源一致。
5. **K 线补抓权限判定**（`strategy.kline`）：改为解析登录主体并检查 `data:write` 权限，
   而不是比较旧版 `LEGACY_TOKEN`。

## 配置
`config.toml` 已同步源新增的 `[cors]` 与 `[auth]` 段（`allow_origins=""`、
`allow_legacy_token=false`、`login_max_fails=5`、`login_ip_max_fails=20`、`login_window_sec=900`）。
`src/config.rs` 对应新增 `allow_legacy_token`、`cors_allow_origins`、`login_max_fails`、
`login_ip_max_fails`、`login_window_sec`。

## 测试
- `cargo test login_guard`：4 个单元测试（账号维度封禁与大小写不敏感、IP 维度跨账号、
  成功只清账号桶、reset），与 `backend/tests/test_login_guard.py` 用例一一对应。
- oracle 对拍（Rust HTTP vs Python TestClient，同一 DB 副本）：
  - 错误密码 5 次 → 401×5，第 6 次 → 429 文案一致（等待秒数随当前时间自然不同）；
  - 换 IP 用正确密码 → 200，返回 principal（permissions 排序一致）；
  - 退出登录 → `{"code":0,"data":null,"message":"已退出登录"}`，随后 `/api/auth/me` 为 guest、
    受保护接口 401；
  - 旧版稳定令牌默认 → 401。
- HTTP 全站对拍：130 个 GET 用例（含 12 个未登录门禁用例），124 个 0 差异，剩余差异均为已登记的
  Q-004/Q-011/Q-014 或实时时间/DB 文件大小字段。

## 差异 / 待确认
- `/api/docs`、`/api/openapi.json`：已实现（`src/modules/system.rs` + `swagger_ui.html` + 嵌入 `migration/audit/openapi.json`，后者由源 `app.openapi()` 导出；Q-013 已闭环）。
- 登录失败限流为进程内单实例（与源一致，Q-009）。

## 校验文案矩阵（2026-12-24）
基于 `migration/audit/openapi.json` 自动生成 189 个非法入参用例（min-1 / max+1 / 非整数 / 空串 / 非法 bool /
pattern 不符 / 缺少必填 / 路径参数非整数），Python TestClient vs Rust axum：
`TOTAL cases=189 same=189 diff=0`。
涉及修复：`extract.rs` 增加 Pydantic 文案助手与 serde 错误翻译；`track/purge` 的 `dry_run` 大小写不敏感；
`strategy` 的 `include_avoid`/`force` 非法布尔文案；`users` 改用 `ApiPath`（非法 uid 返回 422 而非 400）；
路径参数名推断（`/api/watchlist/groups/{gid}`、`/items/{wid}` 等）。
