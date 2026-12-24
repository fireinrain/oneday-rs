# Prompt 03：迁移一个业务模块（每次只执行一个）

本次目标模块：`<填写审计确认的模块名>`。

先阅读对应 Python 路由、Depends、Pydantic 模型、Service/Repository、测试和 API 兼容矩阵。严格按原实现行为迁移。

执行顺序：
1. 列出本模块的全部 method/path、权限、请求/响应 schema、副作用和数据库访问。
2. 建立 DTO 与序列化测试，重点核对缺省/null、alias、日期、Decimal、Enum、校验行为。
3. 实现 repository，并用测试数据库验证真实 SQL、排序、分页、事务和约束。
4. 实现 application service，迁移业务规则和状态流转。
5. 实现 Axum handler/routes 与所需 extractor/middleware。
6. 编写新旧实现的契约测试：相同输入比较状态码、headers、response body、错误格式。
7. 更新 API_COMPATIBILITY_MATRIX.md；未通过契约测试不得标 VERIFIED。
8. 更新 checklist 和风险登记。

不得迁移范围外模块，不得改变 DB schema，不得删除 Python 原代码。遇到不明确的业务规则标记 NEEDS_CONFIRMATION。

完成后执行 fmt/check/test/clippy，并汇报变更、覆盖接口、测试结果、差异与剩余问题。
