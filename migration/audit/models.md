# Pydantic 模型与请求 DTO 清单

由 `app/schemas.py` 与各 router 内联 `BaseModel` 扫描整理；Rust 侧 DTO 在各自模块 `dto.rs`/`mod.rs` 中实现，语义以原模型默认值为准。

## app/schemas.py
| 模型 | 字段 | 默认/约束 | 使用接口 |
|---|---|---|---|
| FetchRequest | start: str, end: str, codes: list[str] \| None | start/end 必填 YYYYMMDD；codes 默认 None | POST /api/data/fetch, /api/data/kline/backfill |
| BacktestRequest | strategy, start, end, params, buy_rule, hold_days | strategy="stock-skill", params={}, buy_rule="confirm", hold_days=1 | POST /api/backtest |
| PickRequest | strategy, date, buy_timing, params, include_avoid, top_n | strategy="stock-skill", buy_timing="auction", include_avoid=true, top_n=60 | POST /api/pick |
| KlineQuery | start, end | 均可选 | 公共 K 线查询 |
| GameNewRequest | mode, style, days, warm_start, blind, code, capital | mode="daily", style="verdict", days=60, warm_start=30, blind=true, code=null, capital=200000 | POST /api/game/new |
| GameActionReq... | 见 router | 见 router | /api/game/{sid}/action |

## Router 内联模型（按模块）
- **auth**: `LoginRequest {email="", password="", username=""}`（任一账号字段为空时取另一个；全空/密码空 → 401 "账号或密码错误"）。
- **users**: 直接 `body: dict`（无 Pydantic 校验），Rust 侧保持手写校验与错误文案：必填/密码长度>=6/角色合法/内置管理员保护/最后一名 super_admin 保护。
- **fundflow**: `ImportFlowRequest {rows?: list, data?: list}`（rows 优先，空则 data）。
- **watchlist**: `AddIn`, `WatchlistImportIn`, `BatchRemoveIn`, `AlertsIn`, `GroupCreateIn`, `GroupUpdateIn`, `GroupItemIn`（详见 `app/routers/watchlist.py`；Rust DTO 与其默认值一致）。
- **track**: `TrackAddRequest {code, zt_date}`, `BatchRemoveRequest {ids: list[int]}`, `TrackFilter` query 依赖（status/code/...）。
- **portfolio**: `PortfolioNewRequest`, `PortfolioRenameRequest`, `PortfolioTradeRequest`。
- **diary**: `DiarySaveRequest`, `DiaryAutoFillRequest`, `DiaryImportRequest {rows: list[dict]}`。
- **backfill_admin**: `BackfillStartRequest {mode/from/to/...}`, `BackfillDeleteRequest {year}`, `MarketAmountImport`。
- **数据代理/游戏/国家队等**：其余 dict/list body 均保持原字段与默认值；详见各 router 源文件。

## 兼容注意
1. 缺失字段 vs 显式 null：Pydantic 对 `str = ""` 字段传 `null` 会 422；Rust `#[serde(default)]` 的 `String` 对 null 会反序列化失败 → 422，与 Pydantic 一致；但 `Option<String>` 需保留 null。
2. 数值宽松转换：Pydantic v2 默认把 `"10"` 转 int、`true` 转 1；如业务依赖，Rust DTO 用自定义 `deserialize_with` 复刻或在契约测试中标记差异。
3. body 为 `dict` 的接口：任意 JSON 对象均可，缺失键按空值处理；非对象 body FastAPI 返回 422。
4. 错误文案：Rust 422 message 为 `body: ...` / `query: ...` 形式，可能与 FastAPI 的具体文案不同但状态码/信封一致；如前端依赖精确文案，记入 NEEDS_CONFIRMATION。
