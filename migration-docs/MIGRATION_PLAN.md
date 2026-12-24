# FastAPI → Rust Axum 迁移规划

文档版本：1.0  
制定日期：2026-12-23

## 1. 迁移目标与原则

**第一目标是业务行为兼容，而不是把 Python 代码逐行翻译成 Rust。**

优先级：

1. API 契约兼容：路径、方法、参数、默认值、状态码、响应结构、错误格式、认证方式和响应头。
2. 数据正确性：表结构、事务边界、唯一约束、排序、分页、时间和金额精度。
3. 业务规则一致：权限、状态流转、幂等、边界条件、第三方服务交互。
4. 可运维性：配置、日志、指标、追踪、健康检查、启动关闭、部署和回滚。
5. 性能优化：在兼容性通过后再做，不要把优化与迁移混在一个改动里。

第一轮不同时进行数据库换型、API 改版、认证升级和大规模业务重构。确需改变时，作为独立变更记录兼容策略。

## 2. 总体迁移策略

采用**渐进式垂直切片**，不建议一次性重写整个服务后整体上线。

```text
FastAPI 现网服务
   │
   ├─ 只读审计：路由 / schema / Depends / DB / jobs / integrations
   ├─ 冻结契约：OpenAPI + 行为测试 + 数据库基线
   ├─ 创建 Axum 工程骨架和通用基础设施
   ├─ 挑选低耦合模块，完成 route → service → repository → tests
   ├─ 新旧实现契约测试、集成测试、性能测试
   ├─ 网关按路径或流量比例切换；异常立即回滚
   └─ 逐模块迁移，全部通过后再归档 Python 实现
```

Python 版本必须保留为当前行为基准，直到所有迁移接口完成验收。对写接口不可无脑双发影子请求，否则可能重复下单、扣款、发消息或写数据。

### 2.1 功能分级

- P0：对外 API、核心业务、数据库读写、认证授权、支付/订单等状态流程。
- P1：定时任务、后台任务、文件上传下载、缓存、消息队列、WebSocket、SSE、第三方服务。
- P2：内部管理脚本、低频工具、开发辅助功能，可后续迁移。
- P3：已废弃或确认不再使用的功能。必须由项目负责人确认，AI 不得自行删除。

## 3. 阶段 0：审计现有 FastAPI 仓库（只读）

AI 首先扫描代码、配置、测试和部署文件，不允许改动业务代码。审计报告必须保存到 `migration/audit/`。

### 3.1 项目与运行环境

清点 Python、FastAPI、Starlette、Pydantic 版本；uv/Poetry/pip 方式；启动命令和 worker；环境变量与密钥来源；Docker、Compose、K8s、CI/CD；开发/测试/预发/生产差异；启动初始化和关闭清理逻辑。

### 3.2 API 路由

从应用导出真实 OpenAPI JSON，并与代码路由扫描交叉核对。每条路由登记：

- method、path、prefix、tags、operationId。
- path/query/header/cookie 参数及默认值、别名和校验。
- body schema、文件/表单、Content-Type、上传限制。
- response model、状态码、响应头、媒体类型。
- Depends/Security 链、认证、角色和租户权限。
- 分页、排序、过滤、幂等和限流规则。
- 流式响应、SSE、WebSocket、长轮询。
- 副作用：写 DB、发消息、邮件、支付、调用外部服务。

产物：`routes.csv`、`openapi.json`、复杂路由说明。

### 3.3 Depends 与调用链

扫描 `Depends()`、`Security()`、`yield` dependencies、Router-level dependencies、全局依赖、中间件、异常处理器、共享 Service/Repository/DAO。标记依赖是否创建 session、开事务、校验权限、写审计日志或执行清理动作。

每条路由应梳理成：

```text
HTTP route
  -> auth / request context / dependency
  -> application service
  -> domain rules
  -> repository / external gateway
  -> database / cache / queue / third-party API
```

### 3.4 Pydantic 模型

登记所有模型、嵌套类型、泛型、alias、validator、序列化器、extra 配置、ORM/from_attributes、Decimal、datetime、UUID、Enum、bytes、UploadFile、Union 等。

必须区分**字段缺失、字段显式 null、字段有值**。需要保留三态时，Rust 侧不能简单用 `Option<T>` 抹平差异，可使用 `Option<Option<T>>` 或自定义反序列化类型。

### 3.5 数据与基础设施

登记数据库类型/版本、schema、索引、外键、唯一约束、事务隔离、锁、软删除、租户隔离、审计字段、特殊字段类型、ORM 与迁移工具。并登记 Redis key/TTL/锁/发布订阅、对象存储、队列、邮件/短信/支付/AI 等外部服务。

首轮默认复用现有数据库与 schema。**应用框架迁移不等于数据库迁移。**

### 3.6 后台任务

分别识别 FastAPI `BackgroundTasks`、`asyncio.create_task`、APScheduler、Celery/RQ、队列消费者、定时任务和异步事件处理。记录持久性、重试、幂等、并发、失败补偿、时区和任务状态。

不能把所有任务都替换成 `tokio::spawn`：进程内任务不能保证进程崩溃后恢复，也不提供跨实例调度。重要任务应保留原队列或明确迁移到可靠任务系统。

### 3.7 审计完成门槛

至少生成：

- `PROJECT_AUDIT.md`：项目总览和运行方式。
- `routes.csv`、`openapi.json`：接口基线。
- `models.md`：Pydantic 模型和兼容风险。
- `dependencies.md`：Depends、认证和中间件依赖图。
- `database.md`：schema、ORM、事务和数据类型。
- `integrations.md`：缓存、队列、任务和第三方服务。
- `deployment.md`：构建、部署与运维。
- `risk-register.md`：风险、影响、缓解、负责人。

缺少关键审计信息时，先补全，不得开始批量生成 Rust 代码。

## 4. FastAPI 到 Axum 概念映射

| FastAPI | Axum / Rust | 关键差异 |
|---|---|---|
| `FastAPI()` | `Router` + `axum::serve` | 应用构建与进程启动分离 |
| `APIRouter` | 子 `Router` | 按业务域拆分后合并 |
| endpoint | async handler | handler 应薄，调用 application service |
| `Depends()` | `State`、Extractor、显式依赖构造 | 不要模仿通用 Depends 容器 |
| lifespan | 启动初始化 + `AppState` + graceful shutdown | 明确资源生命周期 |
| Pydantic | Serde struct/enum | 不会自动复刻全部 Pydantic 语义 |
| validators | TryFrom/自定义校验函数 | 区分输入校验和业务规则 |
| `HTTPException` | 统一 `ApiError` + `IntoResponse` | 统一错误 JSON 和状态码 |
| middleware | Tower / tower-http layer | 注意执行顺序与作用范围 |
| `BackgroundTasks` | 可靠队列或受控 worker | 取决于任务是否必须持久化 |
| `UploadFile` | Multipart extractor / stream | 限制尺寸、内存和临时文件清理 |
| `StreamingResponse` | body stream | 验证断连、背压、资源释放 |
| WebSocket | `WebSocketUpgrade` | 保持鉴权、心跳、广播和断连语义 |
| TestClient | Tower `ServiceExt::oneshot` + 集成测试 | 需要真实测试 DB/依赖替身 |
| OpenAPI | 原 OpenAPI 基线；可选 utoipa | 生成文档不等于契约兼容 |

### 4.1 依赖注入设计

不要在 Rust 中重新发明 Python 式自动依赖图。按三类处理：

1. **应用级资源**：数据库池、Redis、HTTP client、配置、消息生产者放入 `AppState`，用 `State<AppState>` 读取。共享资源使用 `Arc`；连接池只在启动时创建一次。
2. **请求级上下文**：用户身份、租户、request id 等通过 middleware 或 extractor 解析，以类型化结构传递。
3. **业务依赖**：handler 调用 application service；service 接收 repository/gateway。领域层不依赖 Axum 的 Request、State 或 HTTP 类型。

对 `yield` dependency，显式建模 session/transaction 的作用域，确保成功提交、失败回滚和资源释放语义一致。

### 4.2 数据模型与序列化兼容

逐模型验证：缺省字段是否输出 null、alias/case 转换、日期时区与精度、Decimal 是字符串还是 JSON number、Enum 映射、空列表/空对象、额外字段策略、嵌套模型校验、字符串到数字的宽松转换等。

Pydantic 的输入 coercion 和 Serde 默认行为并不完全相同。不要简单 `#[derive(Deserialize)]` 就宣称兼容；应按真实样例编写自定义反序列化和校验。

### 4.3 统一错误模型

建议建立统一 `ApiError`，内部至少包含：Validation、Unauthenticated、Forbidden、NotFound、Conflict、RateLimited、DependencyUnavailable、Internal。

每种错误明确映射 HTTP status、业务 error code、message 和响应字段。内部堆栈、SQL、token、密钥、文件路径不得泄露给客户端。日志中保留错误链和 request id。

## 5. 推荐 Rust 项目结构

以业务模块组织，不采用一个巨大的 `handlers.rs` 或 `utils.rs`：

```text
rust-service/
├── Cargo.toml
├── Cargo.lock
├── config/
├── migrations/                 # 仅当项目已有/需要迁移文件时
├── src/
│   ├── main.rs                 # 进程启动、配置、连接、serve
│   ├── lib.rs
│   ├── app.rs                  # Router 组装
│   ├── state.rs                # AppState
│   ├── config.rs
│   ├── error/                  # ApiError、错误映射
│   ├── middleware/             # auth、request id、日志等
│   ├── infrastructure/        # db、redis、http client、queue
│   ├── common/                 # 通用类型，不放业务规则
│   └── modules/
│       ├── users/
│       │   ├── routes.rs
│       │   ├── handler.rs
│       │   ├── dto.rs
│       │   ├── service.rs
│       │   ├── repository.rs
│       │   └── model.rs
│       └── ...                 # 一个业务模块一个目录
└── tests/
    ├── contract/
    ├── integration/
    └── fixtures/
```

模块内部职责：

- `routes.rs`：路径、method、layer 组合。
- `handler.rs`：提取 HTTP 参数、调用 service、转换 response；不写复杂业务。
- `dto.rs`：请求/响应 DTO，保持 API schema。
- `service.rs`：应用用例、事务编排、权限后的业务流程。
- `repository.rs`：数据库读写抽象或查询实现。
- `model.rs`：领域模型/持久化模型；只有确有差异时才分离。

不要求每个模块机械地创建全部文件。简单 CRUD 可以合并，但边界必须清晰。

## 6. 技术选型决策，不要由 AI 擅自替换

### 6.1 数据库

- 如果原项目主要是显式 SQL、复杂查询、已有 SQL 资产，希望类型化查询：评估 SQLx。
- 如果原项目大量依赖 ORM 关系模型、Active Model、关联加载：评估 SeaORM。
- 若现有数据库访问层复杂，第一阶段优先复用 schema 和 SQL 行为，不以“Rust 更 idiomatic”为由重写查询。
- SQLite、PostgreSQL、MySQL 的特性差异必须按实际数据库确认。

选择前做一个代表性业务模块 POC：查询、事务、批量写、分页、迁移、错误处理和测试。

### 6.2 其他组件

| 能力 | 建议方向 | 决策约束 |
|---|---|---|
| Runtime | Tokio | 与 Axum 的生态一致 |
| Middleware | Tower + tower-http | 先复用成熟 layer，必要时自定义 |
| JSON | Serde | 按 Pydantic 契约补充自定义行为 |
| Outbound HTTP | reqwest | 复用连接池、设置 timeout、限制重试 |
| Logging | tracing | 结构化日志，贯穿 request id/trace id |
| Config | config 或 figment（二选一） | 环境变量优先级与现有配置保持一致 |
| OpenAPI | 原 JSON 基线；可选 utoipa | 不允许 schema 静默漂移 |
| Cache | 保留现有 Redis 协议 | key、TTL、锁语义保持一致 |
| Queue | 尽量复用现有消息系统 | 不用内存 channel 替代可靠消息队列 |

所有依赖须检查维护状态、许可证、feature flags、MSRV、安全公告和目标平台支持。

## 7. 阶段化实施计划

### Phase 0：审计和契约冻结

完成第 3 章所有产物。补充当前 API 请求/响应样例、错误样例、鉴权样例和数据库基线。对敏感数据脱敏。

交付门槛：路由清单与 OpenAPI 可解释的差异为零；核心模型与依赖链已识别；运行和部署过程可复现。

### Phase 1：Rust 工程骨架

建立 Cargo 工程、配置加载、结构化日志、AppState、Router、健康检查、优雅关闭、错误响应、CORS、请求体限制、超时、request id。

先实现：

- `GET /health/live`
- `GET /health/ready`
- `GET /` 或原有根路由（如果存在）

不迁移真实业务，不改数据库 schema。

门槛：本地、CI、容器构建成功；服务可启动、关闭；配置缺失能给出清晰错误；敏感配置不进日志。

### Phase 2：基础设施适配

逐个接入 DB pool、Redis、出站 HTTP、对象存储和消息队列。每种基础设施都要实现 timeout、错误映射、连接池与关闭逻辑；为关键依赖提供可替换测试配置。

门槛：连接失败时 readiness 正确反映；事务在异常路径回滚；资源不会每个请求重复创建。

### Phase 3：选择一个垂直模块试迁移

选择低耦合、低副作用、覆盖典型技术的模块。按以下顺序实现：

1. DTO 和序列化测试。
2. Repository 查询和数据库集成测试。
3. Service 业务规则和事务测试。
4. Handler 与 routes。
5. 鉴权、权限、限流等 middleware/extractor。
6. OpenAPI/契约差异和端到端测试。

不要同时迁移大量模块。首个模块的作用是验证架构、依赖选型、测试方法和 AI 工作流。

### Phase 4：按依赖关系迁移剩余模块

推荐先迁移基础字典/只读查询，再迁移普通 CRUD，再迁移复杂状态流转，最后迁移支付/消息/任务/文件流/WebSocket 等副作用或长连接模块。具体顺序以审计依赖图为准。

每个模块必须单独满足 API 兼容性与数据正确性门槛才能合并。

### Phase 5：非 HTTP 能力迁移

逐项迁移 worker、cron、queue consumer、WebSocket/SSE、文件上传下载。为每个任务定义唯一任务 ID、幂等键、重试策略、最大执行时间、死信/补偿逻辑和监控指标。

### Phase 6：对比、压测与上线

- 对比所有路由的 method/path/参数/响应 schema。
- 使用脱敏固定样本进行 Python/Rust 响应差异测试。
- 对时间、金额、分页边界、缺省值、权限错误、并发写入做专项测试。
- 同一硬件、数据集、连接池和 worker 条件下压测。
- 先部署不接流量，再内部验证，再小比例切流，逐步增加。
- 保留快速切回 Python 的开关和部署版本。

### Phase 7：下线 Python

全部路由、任务、消费者、定时任务和运维脚本完成迁移；完成至少一个完整业务周期观察；确认回滚窗口结束且数据无差异后，才归档 Python 服务。

## 8. 测试策略与验收标准

### 8.1 测试分层

1. Unit：domain/service 纯逻辑、参数校验、错误映射。
2. Repository integration：真实测试数据库、事务、唯一约束、分页、锁。
3. Handler integration：通过 Tower Service 测试请求/响应。
4. Contract：Python 和 Rust 对同一输入的状态码、响应体、headers 比较。
5. End-to-end：认证、权限、业务状态流转、第三方依赖替身。
6. Load/soak：吞吐、延迟分位数、内存、连接数、长时间运行稳定性。

### 8.2 API 契约对比

比较项至少包括：

- method/path 与 OpenAPI operation。
- query/header/path/body 参数的 required、default、alias、schema。
- HTTP 状态码、Content-Type、响应头。
- JSON key、值、null/缺失、数组顺序（若有语义）。
- 错误体、错误码和认证失败行为。
- 分页总数、边界、排序稳定性。

动态字段（如时间戳、随机 ID）只能按明确规则归一化，不能把所有差异都忽略。

### 8.3 必须覆盖的边界用例

- 空 body、空对象、缺字段、字段为 null。
- 非法类型、越界数值、无效日期、时区边界。
- 未认证、权限不足、过期 token、错误角色/租户。
- 不存在资源、重复创建、并发更新、重复请求。
- 分页 limit=0、最大 limit、空结果、最后一页。
- 数据库断连、Redis 超时、第三方 4xx/5xx/超时。
- 上传过大文件、中途断开、流式响应取消。

### 8.4 完成标准

- P0 路由全部完成，路由清单没有未解释差异。
- 核心业务的成功和失败路径均有自动化测试。
- 关键写操作的事务、幂等和并发行为通过验证。
- 不存在未处理的 `unwrap()`/`expect()` 用户输入路径 panic。
- `cargo fmt --check`、`cargo check`、`cargo test`、`cargo clippy` 通过。
- 容器/部署构建成功，健康检查和优雅关闭正常。
- 关键指标、日志和告警可用。
- 灰度和回滚流程实测通过。

不要仅以代码覆盖率数字作为完成标准。关键业务规则和错误分支必须有测试。

## 9. 性能、安全与可运维要求

### 9.1 性能

- DB、Redis、reqwest client 使用共享连接池。
- 不在 async handler 中执行长时间阻塞 CPU/文件 I/O；必要时使用 `spawn_blocking` 或专用 worker。
- 限制 request body、上传大小、并发连接、查询页大小和任务并发。
- 给 DB、Redis、外部 HTTP 设置合理 timeout；对非幂等写请求不能随意重试。
- 监控 p50/p95/p99、RPS、错误率、连接池等待、CPU、内存和任务积压。

### 9.2 安全

- 配置和密钥只从安全配置源读取，不写入 Git、日志或错误响应。
- 认证算法、签名验证、issuer/audience、过期时间和权限语义按原实现逐项核对。
- 密码哈希参数不能因迁移而降级；优先兼容已有 hash 格式。
- 校验 CORS、CSRF（如适用）、文件类型、路径穿越、SQL 参数化和 SSRF 风险。
- 对管理接口、敏感操作和导出接口保留审计记录。

### 9.3 可观测性

每条请求应有 request id / trace context；结构化日志至少包括 method、route template、status、latency、request id。不能把完整 token、密码、个人敏感数据或大 body 写入日志。

提供 liveness 和 readiness。readiness 检查必要依赖，不应让短暂的非关键依赖故障造成不合理重启风暴。

## 10. 上线切换和回滚

推荐网关按路径/版本路由，或通过明确 feature flag 控制新旧实现。

每次切流前确认：

- Rust 实例健康、配置和密钥正确。
- DB schema 向后兼容，Python 与 Rust 在切换窗口内可共存。
- 队列 consumer 不会重复消费同一业务消息。
- 定时任务只有一个有效调度者，避免双跑。
- 写请求幂等键和去重逻辑一致。
- 回滚只需改路由/开关，不依赖重新构建镜像。

若数据库 schema 确需变更，使用 expand → migrate → contract：先加兼容字段/索引，再双版本兼容，再回填，最后确认旧代码不再依赖后删除。禁止一次部署中直接删除旧字段。

## 11. AI 编码代理执行协议

每次任务必须遵循：

1. 先读 `AGENTS.md`、本规划和相关审计资料。
2. 先列出将修改的文件、目标、风险和验证命令。
3. 小步完成一个可运行的垂直切片。
4. 修改后执行 fmt、check、相关 tests；报告未执行项和原因。
5. 更新接口矩阵、迁移清单和风险登记。
6. 不清楚的业务行为必须标记 `NEEDS_CONFIRMATION`，不得自行脑补。
7. 不得删除 Python 原实现、迁移文件、测试 fixture 或兼容逻辑，除非明确获准。

禁止：

- 一次性重写整个项目。
- 为了编译通过而返回空数据、固定成功响应或吞掉错误。
- 在 handler 中堆积 SQL 和复杂业务规则。
- 让所有错误都变成 HTTP 500。
- 无证据改表、改字段、改索引或改 API schema。
- 对非幂等操作自动重试。
- 用内存队列替代必须持久化的任务系统。
- 将未验证的 crate API 或版本当成既定事实。

## 12. 官方资料

- Axum 文档：<https://docs.rs/axum/latest/axum/>
- Axum GitHub：<https://github.com/tokio-rs/axum>
- Tower middleware 文档：<https://docs.rs/tower/latest/tower/>
- tower-http 文档：<https://docs.rs/tower-http/latest/tower_http/>
- Tokio 文档：<https://docs.rs/tokio/latest/tokio/>
- Serde 文档：<https://serde.rs/>
- FastAPI Dependencies：<https://fastapi.tiangolo.com/tutorial/dependencies/>
- FastAPI Lifespan：<https://fastapi.tiangolo.com/advanced/events/>
- FastAPI Background Tasks：<https://fastapi.tiangolo.com/tutorial/background-tasks/>
