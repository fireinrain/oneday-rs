# AI Agent 迁移规则：FastAPI → Axum

你正在把现有 Python FastAPI 项目渐进迁移到 Rust Axum。必须先阅读 `migration/MIGRATION_PLAN.md`、`migration/PROJECT_AUDIT_TEMPLATE.md`、`migration/API_COMPATIBILITY_MATRIX.md` 和 `migration/MIGRATION_CHECKLIST.md`。

## 最高优先级规则

1. 兼容现有行为优先于代码风格或个人偏好。
2. 未审计前不修改业务代码；第一项任务必须是只读审计。
3. 不猜测业务规则、API schema、数据库结构、权限或第三方服务行为。未知项标记 `NEEDS_CONFIRMATION`。
4. 不一次性重写整个项目；每次仅完成一个可编译、可测试的垂直切片。
5. Python 原实现是行为 oracle。在负责人明确批准前，不删除或改写它。
6. 不擅自更改数据库 schema、API path、状态码、字段名、错误格式、认证逻辑和任务语义。
7. 不以空数据、硬编码成功、吞错误或 `todo!()` 冒充功能实现。
8. 用户输入、数据库数据和外部服务响应不得导致 panic；请求路径避免不受控 `unwrap()` / `expect()`。
9. 不对非幂等操作自动重试；不以 `tokio::spawn` 替代需要持久化的任务队列。
10. 不记录 secret、token、密码或敏感请求体。

## 架构约束

- Web 层使用 Axum 0.8 稳定系列，异步运行时 Tokio。
- 中间件优先使用 Tower / tower-http。
- 共享连接池和客户端在启动阶段建立，置于 AppState，通过类型化方式访问。
- Handler 只负责 HTTP 提取/响应转换，业务流程放 application service。
- 领域逻辑不依赖 Axum 类型。
- 数据访问必须考虑事务、连接池、超时、分页、排序和错误映射。
- DTO 与领域/持久化模型按实际需要分离，不为抽象而抽象。
- API 错误统一映射，禁止所有错误都返回 500。
- 保留现有数据库 schema 和迁移历史，除非任务明确批准修改。

## 每次任务的工作方式

开始前：
1. 阅读相关审计结果和路由的 Python 实现。
2. 说明本次只处理哪个模块、哪些 API、哪些文件。
3. 列出兼容性风险和验证命令。

实施中：
1. 先补测试或 fixture，再实现功能。
2. 保持小步修改，避免顺手格式化无关文件。
3. 对照 Python 实现核对参数、默认值、校验、事务和错误行为。
4. 不能确认的行为停止该处并标 `NEEDS_CONFIRMATION`，其他独立工作可继续。

完成后：
1. 执行 `cargo fmt --check`、`cargo check`、相关 `cargo test`，必要时 `cargo clippy`。
2. 更新 `API_COMPATIBILITY_MATRIX.md` 和 `MIGRATION_CHECKLIST.md`。
3. 汇报修改文件、API 覆盖、测试结果、未完成项和风险。
4. 明确标记功能是 `IMPLEMENTED` 还是 `VERIFIED`；没有契约测试不得标为 VERIFIED。

## 禁止操作

- 未经许可删除 Python 代码、测试、迁移文件或兼容层。
- 将多个模块塞入超大文件或使用无边界的 `utils` 模块。
- 自行替换 SQLx/SeaORM、数据库、缓存、消息队列或认证方案。
- 忽略字段缺失与 null 的区别。
- 改变日期时区、金额精度、分页排序或幂等语义。
- 仅因 Rust 类型系统不方便而放宽验证。
- 为通过测试而修改原有业务期望；如发现 Python 缺陷，应单独报告。
