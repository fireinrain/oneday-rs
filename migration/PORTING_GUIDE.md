# 模块移植指南（子代理必读）

本仓库把 `fight-for-stock`（Python FastAPI）迁移到 Rust Axum。**行为 oracle 是 Python 源码**，要求 100% 功能兼容（路径、方法、参数名/默认值、权限、状态码、响应字段、错误文案、排序/分页、缓存 key/TTL、副作用、数据落库、后台任务语义）。

- Python 源（只读，不要修改）：`/Users/sunrise/CodeGround/WebstormProjects/fight-for-stock/backend`
- API 矩阵：`migration/API_COMPATIBILITY_MATRIX.md`、`migration/audit/routes.csv`、`migration/audit/openapi.json`
- 审计：`migration/audit/*.md`（dependencies/models/database/integrations）
- 源端可用 Python：`/Users/sunrise/CodeGround/WebstormProjects/fight-for-stock/backend/.venv/bin/python`（可用来跑纯函数做 oracle；导入 `app.*` 时可能需要 `PYTHONPATH=/tmp/ffs_pydeps` 提供 redis 模块）。

## 1. 文件所有权（严格）

在你的隔离副本目录里工作。**只允许修改/新增**：

- `src/modules/<你的模块目录>/...`（可任意拆分 `routes.rs`/`dto.rs`/`service.rs`/`store.rs`/`upstream.rs` 等，禁止超大单文件，单个文件尽量 < 800 行）
- `migration/modules/<module>.md`、`migration/modules/<module>.status.json`
- （可选）`tests/<module>_*.rs` 集成测试

**禁止修改**：`Cargo.toml`/`Cargo.lock`、`src/*.rs`（lib.rs、app.rs、db.rs、store.rs、extract.rs、error.rs、response.rs、cache.rs、security.rs、state.rs、tasks.rs、config.rs、scheduler.rs、modules/mod.rs、modules/common.rs）、其它模块目录、已有迁移产物。若需要新的通用 helper 或 crate，把需求写进 `migration/modules/<module>.md` 的「集成需求」小节，并在自己模块内本地实现可用替代；不要等别人。

不要改 `web/`、`data/` 原始数据（本地测试可写自己的 `data/stock.db` 副本或临时库）。

## 2. 现有基础设施 API（`oneday_rs::...`）

### `crate::db`（src/db.rs）
```rust
use crate::db::{self, DbVal, RowMap, t, opt};
pub type RowMap = serde_json::Map<String, Value>; // 动态行：列名 -> JSON 值（Null/整数/浮点/字符串/1/0 布尔）
db::fetch_all(&pool, "SELECT ... WHERE a = ? AND b IN (?,?)", &[DbVal::text(x), DbVal::int(n)]) -> AppResult<Vec<RowMap>>
db::fetch_one(&pool, sql, &binds) -> AppResult<Option<RowMap>>
db::fetch_scalar_str/i64/f64(&pool, sql, &binds) -> AppResult<Option<T>>
db::count(&pool, sql, &binds) -> AppResult<i64>
db::execute(&pool, sql, &binds) -> AppResult<u64>          // 影响行数
db::insert(&pool, sql, &binds) -> AppResult<i64>          // last_insert_rowid
db::upsert_row(&pool, table, &RowMap, &["pk1","pk2"]) -> AppResult<()>
db::upsert_many(&pool, table, &[RowMap], &["pk1","pk2"]) -> AppResult<usize> // 单事务
db::get_meta/set_meta/del_meta(&pool, key[, value])
db::set_fetch_meta(&pool, date, kind)   // meta key = fetch:{kind}:{date}，值=当前 ISO 秒
db::get_fetch_meta(&pool, date, kind) -> AppResult<Option<String>>
db::refresh_kline_year_stat(&pool) -> AppResult<(usize, usize)>
```
`DbVal` 实现 `From<i64/i32/usize/f64/&str/String/&String/bool/Option<T>`；`t("x")`、`opt(Option<T>)` 简写；`DbVal::from_json(&Value)` 可在动态插入时用。
事务需要跨多步时：`let mut tx = state.db.begin().await?; sqlx::query(...).bind(...).execute(&mut *tx).await?; tx.commit().await?;`。
**不要**在持有事务时 await 网络请求。

### `crate::error`
`AppResult<T = Json<Value>> = Result<T, AppError>`。
`AppError::bad_request/unauthorized/forbidden/not_found/conflict/unprocessable/bad_gateway(msg)`，或 `AppError::Http(422, "...".into())`。
未捕获的 `AppError` 非 Http 变体返回 500 `{code:500,message:"服务器内部错误",data:null}`；Http 变体返回对应状态码信封。对应 Python `raise HTTPException(status_code=X, detail="msg")` 用 `AppError::Http(X, "msg".into())`，**文案完全一致**。

### `crate::response`
`success(data)` → `Json<Value>` 信封 `{code:0,message:"ok",data}`；`success_msg(data, message)`；`paginated(items: Vec<Value>, total, page, page_size)`（`pages = max(1, ceil(total/page_size))`，`page_size` 为 0 时注意原行为）。返回类型通常 `Result<Json<Value>, AppError>`。

### `crate::extract`
- `ApiQuery<T>`、`ApiJson<T>`、`ApiPath<T>`：解析失败 → 422 信封。
- 辅助：`flex_bool(raw: Option<&str>, default)`、`flex_opt_bool`、`opt_i64`、`opt_f64`、`int_or`、`py_truthy(Option<&Value>)`。
- Query DTO 必须给所有字段 `#[serde(default)]` 或默认函数，命名与 Python 参数一致（含 `date_` 这类名字；可用 `#[serde(rename="date")]` 映射到 Rust 字段）。FastAPI 对 `?foo=`（空串）给 `str`；`int` 参数传非数字 → 422；bool 接受 true/false/1/0/on/off/yes/no（可用 `Option<String>` + `flex_bool`，非法值尽量 422）。
- JSON body：Pydantic 必需字段缺失 → 422；默认值要一致。`Option<T>` 区分缺失与 null；`#[serde(default)]` 的 `String` 遇 null 反序列化失败 → 422（与 Pydantic `str` 字段拒绝 null 一致）。`dict`/`list[dict]` body 直接用 `serde_json::Value` 或 `Map<String, Value>` / `Vec<Value>`。
- **提取器顺序**：`State`、`AuthUser`（FromRequestParts）→ `ApiPath`/`ApiQuery`（FromRequestParts）→ `ApiJson`（FromRequest，必须最后一个参数）。把权限检查放在 handler 第一行。

### `crate::security`
- `AuthUser(pub Principal)` 提取器：缺失/无效 token → 401 「需要登录」；`user.require_perm("data:write")?` → 403「权限不足」。
- 模块若整组路由都要权限，在每个 handler 加 `user: AuthUser` 并 `user.require_perm("...")?`（不要忘记；公共接口不要加 AuthUser）。
- 权限点：`user:manage, data:read, data:write, pick:run, game:play, portfolio:write, watchlist:write, diary:write, reports:read`。
- 注意 router 级依赖 + handler 级 Depends 叠加：如 `data.py` 中某个 handler 还有 `Depends(require_data_write)` / `require_super_admin`，需要同时满足 router 的 `data:read` 与 handler 的权限。
- `MaybeAuthUser(pub Option<Principal>)` 可选登录。

### `crate::state::AppState`（Clone，直接 `state.clone()` 进异步任务）
字段：`config: Arc<Config>`、`db: SqlitePool`、`cache: AppCache`、`tasks: TaskManager`、`http: reqwest::Client`、`legacy_token: String`。
`Config` 字段：`base_dir, config_path, data_dir, db_path, cache_dir, database_url, default_rolling_days, hot_rank_keep_days, fetch_retry_max, fetch_retry, fetch_timeout, ff_fetch_budget, ff_breaker_fails, ff_breaker_cooldown, admin_email, admin_password, ths_*, report_dir, web_dist, bind, github_token, github_repo, nationaltm_mock`；`config.section_str(section,key)` 读原始配置。环境变量直接 `std::env::var`。

### 缓存（对齐 `app/cache.py`，Redis 原协议；不可用时自动降级直查）
- `modules::common::cached_ok(&state, namespace, func, kwargs_json, ttl_secs, || async { Ok(data_value) }).await -> AppResult<Json<Value>>`
  - namespace 是 Python `fn.__module__` 末段，如 `api:review`、`api:watchlist`、`api:cb_volume`、`api:hot_rank`、`ff:fundflow` 等（**看源文件里 `invalidate_prefix(...)` 与 `@cached(prefix=...)` 确定**；默认 `api`）。
  - key 由 `cached_ok` 生成：`{namespace}/{func}:{md5(py_json(kwargs))[:12]}`。
  - **kwargs 必须与 FastAPI 调用 handler 时的关键字参数一致**：包含该 handler 除 `Depends(...)` 外的所有路径/查询参数（按 Python 参数名，包括未显式传入时的默认值），不包含 body？若 `@cached` 用在带 body 的 POST 上按 Python 实际（wrapper 收到 kwargs 含 body 参数名，如 `req`），请对照源签名构造。不要把「解析后的派生值」放进 kwargs（例如 Python `date: str = ""` 传给 handler 的是 `""`，缓存 key 用 `{"date": ""}` 而不是 latest 日期）。bool/int 用原生 JSON 类型。
  - 缓存写入完整成功信封 `{code:0,message:"ok",data}`。factory 返回 `Err` 时不写缓存并透传错误（对应 Python 抛 HTTPException）。
- 直接读写 Redis：`state.cache.get_json(key)`、`set_json(key, &value, ttl)`、`get_string/set_string/remove`、`invalidate_prefix(prefix)`（前缀边界 `/` 或 `:`；`api:cb_volume` 返回删除数）。`usmarket:last_good`、`crypto:last_good`、代理池 key 等按源精确 key 名。
- 内存态（原 Python 模块级全局）：Rust 用 `static OnceLock<Mutex<...>>` / `LazyLock`（`std::sync::LazyLock` 可用）或 `DashMap`；避免 `unwrap()` 用户输入；锁内不要跨 await 持 std Mutex（可用 `tokio::sync::Mutex`）。

### 任务池（`app/tasks.py`）
- `state.tasks.submit(|| async move { ... Ok(Value) }) -> String`（16 位 hex）。闭包内错误 `AppResult<Value>`；错误消息截断 500 字符写入 `error`。**注意**：在副本里 scheduler 的 `run_daily` 是占位返回 Err，本模块测试别依赖它。
- `state.tasks.get(tid) -> Option<Value>`：`{status, result, error, started, finished}`（started/finished 为 epoch 秒浮点）。
- Python 缺任务时的报错按各 router 原文（如 404「任务不存在或已过期」）。

### 时间（`crate::time`）
`now_cn() -> DateTime<FixedOffset>`（+08:00）、`today_ymd()`、`now_str()`（`YYYY-MM-DD HH:MM:SS`）、`now_iso_secs()`、`parse_ymd(&str) -> Option<NaiveDate>`、`fmt_ymd(&NaiveDate)`、`fmt_dash`、`parse_date_loose`、`add_days/next_day/prev_day`、`ts_to_str(secs)`、`year_of/month_of/day_of`、`weekday_mon0`、`days_in_month`、`CN_OFFSET_SECS`。
**所有「现在」都用北京时间**，不要用 `chrono::Local` 或 `Utc::now().date_naive()` 当业务日期。

### 共享 store（`crate::store`）
已有：`pool_table`、`pool_exists/get_pool/get_pool_dates`、`get_kline/get_kline_last_date/get_kline_last_before/delete_kline_year/get_kline_dates`、`save_market_amount/get_market_amount`、`trading_dates/is_trading_day/trading_days_between/prev_trading_day/recent_trading_days/get_calendar_year/calendar_year_exists/save_trade_calendar/holiday_length_within/next_open_days`、`get_meta/set_meta`、`save_pool`、`snapshot_exists/get_snapshot/get_snapshot_dates/latest_snapshot_by_codes/save_snapshot`、`recent_closes/kline_recent_ma/kline_recent_pct`。
其余 `store.py` 函数（自选、组合、游戏、日记、track、pick_perf、nt、资金流等）**由各模块在自己的目录里用 `crate::db` 直接实现**（对照 `app/data/store.py` 的 SQL 语义；SQLAlchemy 的 `insert().prefix_with("OR IGNORE")` → `INSERT OR IGNORE`；`on_conflict_do_update` → `ON CONFLICT(...) DO UPDATE`；列默认值/时间格式保持）。不要修改 `src/store.rs`。

### 外部 HTTP
- 统一用 `state.http`（reqwest，默认 timeout=config.fetch_timeout 秒、连接池、浏览器 UA、`no_proxy`）。特殊需求（更长超时、重定向、不同 UA/Referer、gzip）可以 `state.http.get(url).timeout(...).header("Referer", ...)` 或为本模块另建 `OnceLock<reqwest::Client>`。
- 重试：参照 Python `fetcher.py` 的重试语义（`config.fetch_retry` 为额外重试次数，硬上限 3；非幂等不重试；具体照抄源实现）。错误不要静默返回假数据；源实现有降级/缓存就用同样的降级并记录警告日志。
- 上游数据源（东财 push2/push2his、腾讯 qt/ifzq、新浪、财联社、同花顺、GitHub、CoinLore/Gate 等）按 Python 源里实际请求的 URL/参数/headers/解析方式逐一复刻（可读 `app/data/fetcher.py`、`akshare_compat.py`、`thsdsource.py` 等）。Rust 无 akshare/thsdk，允许直连对应 HTTP；如果某个源确实无法从当前环境取数，保留与原实现一致的降级/错误路径，并把「数据源差异」写入模块文档与最终报告。
- JSON 解析用 `serde_json::Value` 动态取字段；HTML/文本用 `regex` 或字符串分割。
- 注意 Python `requests` 默认跟随重定向、`json=` vs `data=`、`params=`；reqwest `.query(&[...])`、`.form(&[...])`、`.json(&v)`。字符集用 `.text()`（reqwest charset feature 已启用）。

### 其它 crate（已在 Cargo.toml，直接用）
`axum 0.8`, `tokio`, `tower`, `tower-http`, `sqlx 0.8 (sqlite)`, `serde`, `serde_json`, `reqwest 0.12`, `tracing`, `chrono`, `toml`, `thiserror`, `sha2`, `hmac`, `pbkdf2`, `rand`, `hex`, `base64`, `dashmap`, `redis`, `md5`, `url`, `regex`, `futures`, `bytes`, `http`, `zip 2`。**禁止新增依赖**。

## 3. 模块结构约定

- 每个模块目录导出 `pub fn router() -> axum::Router<AppState>`，内部可拆多个子 router 再 `.merge(...)`；所有路由路径写全（含 `/api/...` 前缀）。Axum 0.8 路径参数写法 `{param}`（不是 `:param`），如 `/api/portfolio/{pid}`。同一路径不同 method 用 `.route(path, get(h).post(h2))` 或分别 route（axum 合并 method router）。
- 若模块需要被调度器/其它模块调用，额外导出 `pub async fn xxx_job(state: &AppState, ...) -> AppResult<Value>`，签名/返回结构与 Python 对应函数一致，并写进模块文档「调度/集成导出」。
- 后台调度循环**不要**在本模块自起线程（除了模块文档明确要求由调度器启动的 job 函数）；由主 `scheduler.rs` 统一驱动。模块仅导出 job 函数。
- 静态/启动初始化（如 `purge_backup_dir`、`cleanup_mock_if_needed`）导出函数，写进文档，由主入口调用。
- 在 `src/modules/<module>/mod.rs` 中替换占位实现（保留 `pub fn router()`），不要改其它模块。

## 4. 行为兼容要点（高频坑）

1. **Python falsy 语义**：`x or default`、`if x:` 对 `""/0/None/[]/{}` 为假。Rust 必须显式处理空串/0。`row.get("k").and_then(Value::as_str).filter(|s| !s.is_empty())`。
2. **错误文案逐字一致**：把 Python 源中所有 `HTTPException(status_code, detail)` / `raise ValueError` 被 catch 后的文案抄准；状态码一致（400/401/403/404/409/422/502/503/500）。未处理异常走 500 通用文案，不要泄露内部细节。
3. **数字/None 序列化**：NaN/Inf 在 JSON 中不能输出（Rust serde_json 会报错/变 null），源若用 `isfinite` 转换则照做；`NULL` 列映射为 `null`。Python `round(x, n)` 与 Rust 四舍五入有差异，需要时按源意图用 `(x*p).round()/p`。整数除法/浮点除法注意 `//` vs `/`。
4. **排序**：Python `sorted(key=lambda)` 是稳定排序；Rust `sort_by` 是稳定排序，`sort_unstable_by` 不稳定。多键排序/None 排序（Python 3 中 None 与数字比较会 TypeError，源通常过滤或给默认值）照抄逻辑。SQL `ORDER BY` 原样保留。
5. **日期**：`YYYYMMDD` 字符串；`date.today()`/`datetime.now()` 源若有 naive 用法，迁移统一用北京时间（`time::now_cn()`/`now_str()`）——这属于已知且期望的修正；纯展示时间戳与源偶有 8 小时差异可接受但尽量一致。
6. **分页**：`pages = max(1, ceil(total/page_size))`；`page` 边界（<=0 或超出）照源处理。
7. **字段名/结构**：响应 JSON 字段名、嵌套结构、顺序无关但集合必须一致；不要多字段/少字段。空结果时源返回 `{items: [], ...}` 还是 `null` 要一致。
8. **缓存失效**：所有写操作后源调用 `invalidate_prefix(...)` 的地方都要调用（`state.cache.invalidate_prefix("api:xxx").await`），返回的 cleared 计数若参与响应要一致。
9. **并发/阻塞**：CPU 重计算（回测、全市场扫描、lunar 计算循环）用 `tokio::task::spawn_blocking` 或在异步中分片，避免长时间阻塞 runtime；SQLite 查询本身异步。
10. **响应类型**：个别接口返回非 JSON（如备份下载 zip、日记导出 `Response`），需要自己构造 `axum::response::Response`（设置 `Content-Type`、`Content-Disposition` 等 header，状态码/内容字节与源一致）。其余均返回 `Json<Value>` 信封。
11. **不吞错**：不要用 `let _ = ...` 吞掉业务错误；日志用 `tracing::{info,warn,error,debug}`（不要在日志里打印 token/密码/敏感体）。
12. **安全**：路径参数/查询值进 SQL 用绑定参数；动态表名/列名白名单；不执行上游返回的任意 SQL/命令。
13. **代码风格**：`cargo fmt`；避免 `unwrap()/expect()` 于请求路径（初始化/常量可用）；中文注释可保留，模块顶部一句话说明；不要 `todo!()`/假数据。

## 5. 测试与交付物（必须全部完成）

1. `cargo check` 无 error（你自己的模块必须零错误；现有全局 warning 不要求清零）。
2. `cargo fmt`（至少对你改的文件）并在报告里给出 `cargo check` 输出。
3. 为你模块添加并运行测试（`cargo test <过滤>` 或 `cargo test --lib`；把测试放在模块内 `#[cfg(test)] mod tests` 或 `tests/<module>_*.rs`）。至少覆盖：
   - 纯函数/算法（评分、计算、解析、缓存 key 构造）；
   - DTO/查询参数反序列化默认值与边界；
   - 若可行：用临时 SQLite（`FFS_DATA_DIR` 指向临时目录或直接复制 fixture）或真实 `data/stock.db` 只读查询验证关键 SQL/接口输出。**不要写坏原库**（在副本目录内操作 `data/stock.db` 也会改变副本；如需改动请先备份副本 DB 或使用临时 DB）。
   - 可选：用 Python oracle 比对纯函数输出（`PYTHONPATH=/tmp/ffs_pydeps <venv python> -c ...`）。
4. 更新 `migration/modules/<module>.md`：覆盖 API 列表、实现说明、缓存 key/TTL、调度/集成导出、测试命令与结果、差异与待确认项、集成需求（如需）。
5. 写 `migration/modules/<module>.status.json`：`{"GET /api/...": {"status": "IMPLEMENTED", "test": "<测试名或命令>", "note": ""}, ...}`。**没有真实契约验证不要写 VERIFIED**，用 `IMPLEMENTED`。
6. 最终回复：简洁列出修改文件、`cargo check`/`cargo test` 结果、遗留差异/待确认项（不要粘贴大量代码）。