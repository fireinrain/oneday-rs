# API 兼容性矩阵

每个 FastAPI operation 必须有一行记录；同一路径不同 method 分开记录。由审计生成初始内容，再由迁移任务逐条更新。

| ID | Method | Path | Auth/Role | Request schema | Response schema | Status codes | Side effects | Rust 状态 | Contract test | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| API-0001 | GET | /example | UNKNOWN | UNKNOWN | UNKNOWN | UNKNOWN | none | NOT_STARTED | TODO | 示例行，替换为真实路由 |

## 每个接口的详细核对项

- [ ] HTTP method 和 path 完全一致（包括尾部斜杠策略）。
- [ ] Path/query/header/cookie 参数名称、别名、默认值和必填性一致。
- [ ] 输入类型、边界、枚举、格式校验一致。
- [ ] 缺失字段、显式 null、空字符串、空数组语义一致。
- [ ] 认证、角色、租户和资源级权限一致。
- [ ] 成功状态码、错误状态码、响应头和 Content-Type 一致。
- [ ] 响应字段、字段命名、null 输出、数值/日期序列化一致。
- [ ] 分页、排序、过滤、总数、边界结果一致。
- [ ] 数据库事务、幂等和外部副作用一致。
- [ ] 日志/审计行为满足原有要求。
- [ ] Python 与 Rust 的契约测试通过。

## 状态定义

- `NOT_STARTED`：未开始。
- `IN_PROGRESS`：正在迁移。
- `IMPLEMENTED`：代码完成，但契约验证未完成。
- `VERIFIED`：自动化契约测试和集成测试通过。
- `BLOCKED`：依赖业务确认或基础设施前置条件。
- `WONT_MIGRATE`：经负责人明确批准不迁移，并记录替代方案。

## 差异记录

| API ID | 差异 | 是否破坏兼容 | 原因 | 处置方案 | 批准人 |
|---|---|---|---|---|---|
