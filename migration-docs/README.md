# FastAPI → Rust Axum 迁移工作包

这套文档用于交给 AI 编码代理执行迁移。由于当前没有提供 Python 仓库源码，它是一份可落地的通用迁移方案，不会假设你的具体业务、数据库或目录结构。

## 文件

- `MIGRATION_PLAN.md`：迁移原则、架构、技术映射、实施阶段与验收标准。
- `PROJECT_AUDIT_TEMPLATE.md`：AI 扫描现有 FastAPI 项目时填写的项目画像。
- `API_COMPATIBILITY_MATRIX.md`：逐接口兼容性核对表。
- `MIGRATION_CHECKLIST.md`：阶段门禁、测试、发布和回滚清单。
- `AGENTS.md`：放在代码仓库根目录供 AI 遵循的长期执行规则。
- `prompts/`：分阶段的 AI 任务提示词。

## 使用顺序

1. 将本目录中的文件复制到 Python 项目仓库的 `migration/` 目录（`AGENTS.md` 可复制到仓库根目录）。
2. 先执行 `prompts/00-audit.md`，仅审计，不允许修改业务代码。
3. 人工审核路由、数据模型、依赖、数据库和任务清单。
4. 依次执行后续提示词，每次只迁移一个业务模块。
5. Python 服务在所有接口通过契约测试、灰度和回滚验证前必须保留。

## 技术基线

- Axum 0.8 稳定系列；不要直接使用仓库 `main` 分支未发布的破坏性变更。
- Tokio 作为异步运行时；Tower / tower-http 负责中间件。
- Serde / serde_json 负责数据序列化。
- tracing / tracing-subscriber 负责日志与分布式追踪接入。
- reqwest 负责出站 HTTP 请求。
- 数据库根据现有项目选择 SQLx 或 SeaORM，不在审计前强制换 ORM。
- 若需要 Rust 端生成 OpenAPI，可评估 utoipa；原 FastAPI OpenAPI 应先作为兼容性基线。

实施时重新核实 crate 版本与 feature flags，并提交 `Cargo.lock`。不要依赖未锁定的 `*` 版本。
