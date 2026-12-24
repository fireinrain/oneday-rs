# 迁移执行与发布检查清单

## A. 审计阶段

- [ ] 获取可运行的 Python 项目和完整依赖锁文件。
- [ ] 导出 OpenAPI JSON，并与源码路由扫描交叉校验。
- [ ] 路由逐条登记到 API 兼容矩阵。
- [ ] 识别所有 Depends / Security / middleware / exception handler。
- [ ] 清点 Pydantic 模型、自定义 validator 和序列化行为。
- [ ] 清点 DB schema、事务、索引、锁、ORM 和迁移工具。
- [ ] 清点 Redis、消息队列、后台任务、cron、WebSocket、SSE。
- [ ] 记录部署、健康检查、日志、指标和回滚方式。
- [ ] 建立风险登记，未知项标为待确认。

## B. 工程骨架

- [ ] Cargo 工程和锁文件建立。
- [ ] 配置加载与启动时配置校验。
- [ ] AppState 只持有共享资源，不在 handler 内重复创建连接池。
- [ ] Router 组装与模块边界建立。
- [ ] 统一 ApiError / IntoResponse。
- [ ] tracing、request id、基础访问日志。
- [ ] CORS、body limit、timeout、必要 middleware。
- [ ] liveness / readiness。
- [ ] graceful shutdown。
- [ ] CI：fmt、check、test、clippy、容器构建。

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

- [ ] 后台任务的持久性、重试、幂等和失败补偿已经验证。
- [ ] cron 不会在多个实例重复执行。
- [ ] 消息消费不会重复造成业务副作用。
- [ ] 上传大小、文件类型和临时文件清理正确。
- [ ] Streaming/SSE 客户端断连时资源释放。
- [ ] WebSocket 鉴权、心跳、广播、重连语义正确。
- [ ] 外部 HTTP 设置连接/请求超时和有限重试。

## E. 灰度上线

- [ ] Rust 服务不接流量时已完成部署验证。
- [ ] readiness、日志、指标和告警已验证。
- [ ] 新旧版本在当前 DB schema 下可共存。
- [ ] 写接口幂等和重复请求行为一致。
- [ ] 定时任务/消费者没有双重运行。
- [ ] 小流量灰度通过。
- [ ] 错误率、延迟、资源和业务指标正常。
- [ ] 回滚开关已演练，不依赖重新构建。
- [ ] 逐步扩大流量并记录每次变更。

## F. 下线 Python

- [ ] 所有 P0/P1 能力已迁移或获得书面豁免。
- [ ] 所有 API 已 VERIFIED 或有批准的差异说明。
- [ ] 后台任务、cron 和队列消费者已完成切换。
- [ ] 数据一致性检查完成。
- [ ] 已观察至少一个完整业务周期。
- [ ] 回滚窗口结束且负责人批准。
- [ ] Python 服务、镜像、密钥和告警规则按计划归档/清理。
