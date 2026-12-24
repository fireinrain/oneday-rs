# 迁移执行与发布检查清单

## A. 审计阶段
- [x] 获取可运行的 Python 项目与依赖锁（`backend/.venv` + `requirements.txt`）。
- [x] 导出 OpenAPI JSON（157 paths / 171 operations）并与源码路由扫描交叉校验 → `migration/audit/openapi.json`、`routes.csv`。
- [x] 路由逐条登记到 API 兼容矩阵 → `migration/API_COMPATIBILITY_MATRIX.md`。
- [x] 识别 Depends / Security / middleware / exception handler → `migration/audit/dependencies.md`。
- [x] 清点 Pydantic 模型与序列化风险 → `migration/audit/models.md`。
- [x] 清点 DB schema、事务、索引、批量写 → `migration/audit/database.md`、`migration/001_schema.sql`。
- [x] 清点 Redis、后台任务、cron、外部 HTTP → `migration/audit/integrations.md`。
- [x] 记录部署、健康检查、日志、回滚 → `migration/audit/deployment.md`。
- [x] 建立风险与待确认清单 → `migration/audit/risk-register.md`、`migration/NEEDS_CONFIRMATION.md`。

## B. 工程骨架
- [x] Cargo 工程与 `Cargo.lock` 建立（Axum 0.8, Tokio, SQLx 0.8 SQLite, reqwest, redis 0.32, tower-http 0.6 等）。
- [x] 配置加载（`config.toml` + 环境变量覆盖，脱敏日志）。
- [x] AppState 持有 DB 池、HTTP client、缓存、任务池、配置（启动时创建一次）。
- [x] Router 组装与模块边界（`src/modules/*`）。
- [x] 统一 `AppError` / `IntoResponse`。
- [x] tracing、`x-request-id`、访问日志（TraceLayer）。
- [x] CORS、16MiB body limit、300s timeout、panic 兜底（500 信封）。
- [x] `/health/live`、`/health/ready`、优雅关闭。
- [ ] CI：fmt、check、test、clippy、容器构建（本次迁移收尾补齐）。
- [x] Redis 缓存协议保留（key/TTL/single-flight/前缀失效/降级），未替换为其它缓存。

## C. 每个业务模块
- [ ] 确认 Python 行为样例与数据 fixture。
- [ ] DTO 与序列化兼容测试。
- [ ] Repository/DB 集成测试。
- [ ] Service 业务规则与事务测试。
- [ ] Handler/routes 实现。
- [ ] 权限与认证测试。
- [ ] 错误码与异常分支测试。
- [ ] 契约矩阵状态更新为 VERIFIED。
- [ ] 更新 OpenAPI 差异报告。
- [ ] 更新迁移风险登记。

## D. 特殊能力
- [ ] 后台任务的持久性、重试、幂等和失败补偿已验证（保持原语义）。
- [ ] cron 不会在多个实例重复执行（原实现单实例；多实例需确认）。
- [ ] 消息消费不会重复造成业务副作用（项目无消息队列）。
- [ ] 上传大小、文件类型、临时文件清理正确（备份 zip 临时目录启动清空）。
- [ ] Streaming/SSE 客户端断连释放（无 SSE/WS；备份下载 FileResponse/流）。
- [ ] WebSocket 鉴权/心跳（项目无 WebSocket）。
- [x] 外部 HTTP 共用 reqwest client，设置 timeout/连接池；有限重试。

## E. 灰度上线
- [ ] Rust 服务不接流量时完成部署验证。
- [ ] readiness、日志、指标和告警验证。
- [ ] 新旧版本在当前 DB schema 下可共存（只读验证；Redis 缓存键值一致）。
- [ ] 写接口幂等与重复请求行为验证。
- [ ] 定时任务/消费者无双跑（单实例部署或停用 Python 调度器）。
- [ ] 小流量灰度通过。
- [ ] 错误率、延迟、资源和业务指标正常。
- [ ] 回滚开关演练（切回 Python 服务，无需改 DB）。
- [ ] 逐步扩大流量并记录每次变更。

## F. 下线 Python（需负责人明确批准后执行）
- [ ] 所有 P0/P1 能力迁移或获书面豁免。
- [ ] 所有 API VERIFIED 或有批准的差异说明。
- [ ] 后台任务、cron 完成切换。
- [ ] 数据一致性检查完成。
- [ ] 至少一个完整业务周期观察。
- [ ] 回滚窗口结束且负责人批准。
- [ ] Python 服务、镜像、密钥按计划归档清理。
