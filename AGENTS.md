# oneday-rs 迁移规则（AI 代理必读）

本仓库是 `fight-for-stock`（Python FastAPI）向 Rust Axum 的迁移目标。迁移规范来自 `fastapi-to-axum-migration-kit/`，审计与迁移产物在 `migration/`。

## 最高优先级
1. 兼容现有行为优先于代码风格；Python 源实现是行为 oracle。
2. 不修改/删除源 Python 项目；不擅自更改 DB schema、API path、状态码、字段名、错误格式、认证逻辑、任务语义。
3. 不猜测业务规则；无法决定的问题记入 `migration/NEEDS_CONFIRMATION.md`，不阻塞其它独立工作，迁移完成后再集中确认。
4. 不用假数据、硬编码成功、吞错误或 `todo!()` 冒充实现。
5. 请求路径避免 panic；不 `unwrap()` 用户输入；非幂等操作不自动重试。
6. 缓存保留 Redis 原协议（key/TTL/single-flight/前缀失效/降级），不要替换为其它方案。
7. 不记录 token、密码或敏感请求体。
8. 不修改 `fastapi-to-axum-migration-kit/` 原文档。

## 目录约定
- `src/modules/<module>/`：每个业务模块独立目录（`mod.rs`, `routes.rs`, `handler.rs`, `dto.rs`, `service.rs`, `repository.rs` 按需拆分；禁止超大单文件）。
- `src/config.rs`, `state.rs`, `error.rs`, `response.rs`, `extract.rs`, `security.rs`, `cache.rs`, `tasks.rs`, `db.rs`, `store.rs`：共享基础设施。
- `migration/audit/`：审计产物；`migration/API_COMPATIBILITY_MATRIX.md`、`MIGRATION_CHECKLIST.md`、`NEEDS_CONFIRMATION.md`。
- 模块完成时在 `migration/modules/<module>.md` 记录：覆盖 API、测试结果、差异、待确认项。

## 完成后必须执行
`cargo fmt --check`、`cargo check`、相关 `cargo test`，必要时 `cargo clippy`；更新 `migration/route_status.json`（由 `migration/tools/gen_routes.py` 生成矩阵）。没有契约测试不得标 `VERIFIED`。
