# Prompt 01：建立 Axum 工程骨架

前提：`prompts/00-audit.md` 的审计产物已由项目负责人审核。先阅读 AGENTS.md、迁移规划和审计报告。

只建立可运行的 Rust Axum 工程骨架，不迁移真实业务功能。

要求：

1. 使用 Axum 0.8 稳定系列 + Tokio；核实 crate 版本和 feature flags，提交 Cargo.lock。
2. 建立 app/router、AppState、config、error、middleware、infrastructure、modules 目录。
3. 实现配置加载、结构化 tracing、统一 ApiError、request id、CORS（按原配置）、body limit、timeout。
4. 实现 liveness、readiness 和 graceful shutdown。
5. 不创建虚构业务路由，不连接生产数据库，不更改 Python 项目。
6. 添加基础单元/集成测试和本地运行说明。
7. 执行 fmt、check、test、clippy；报告全部结果。

先给出文件计划，再实施。禁止把错误吞掉或返回硬编码业务成功数据。
