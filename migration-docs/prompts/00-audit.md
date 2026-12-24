# Prompt 00：只读审计 FastAPI 项目

你现在只负责审计，不负责迁移代码。先阅读仓库中的 AGENTS.md 和 migration/MIGRATION_PLAN.md。

请扫描整个仓库，完成以下工作：

1. 识别 FastAPI app 入口、启动方式、依赖版本、配置与部署方式。
2. 导出真实 OpenAPI JSON，并从源码扫描路由，生成逐 method/path 的 `migration/audit/routes.csv`。
3. 识别所有 Pydantic DTO、validator、alias、特殊类型与 null/default 语义。
4. 识别 Depends、Security、middleware、exception handlers，并标注副作用和生命周期。
5. 梳理每个路由的 handler → service → repository → DB/外部系统调用链。
6. 盘点数据库 schema、ORM、事务、Redis、消息队列、后台任务、cron、文件、第三方 HTTP、SSE/WebSocket。
7. 整理测试、CI、部署、健康检查、日志、指标和回滚方式。
8. 按模板填写 `migration/PROJECT_AUDIT_TEMPLATE.md`，并生成审计产物。
9. 为风险建立清单，未知信息标记 `UNKNOWN` 或 `NEEDS_CONFIRMATION`，不要推测。
10. 推荐一个低耦合、能覆盖典型技术的首个试迁移模块，并说明选择依据。

限制：本阶段不得修改、删除或格式化现有 Python 业务代码；不得创建大批 Rust 代码。完成后给出审计结论、未确认问题和下一阶段建议。
