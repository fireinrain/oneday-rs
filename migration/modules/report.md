# report 模块迁移记录（每日报告）

## 覆盖 API（4 条，全部要求 `reports:read`）
`GET /api/reports/days`、`GET /api/reports/days/{date}`、`GET /api/reports/content?date=&name=`、`GET /api/reports/search?q=&limit=30`。

## 实现（`src/modules/report/mod.rs`）
- 本地优先：`STOCK_REPORT_DIR`（config.report_dir）→ `<base>/stock-report` → `/app/stock-report`，递归扫描 `*.md`（排除 README），日期取目录 `YYYY/MM/DD` 或文件名中的 `YYYY-MM-DD`。
- 报告分类：文件名包含 `stock-skill` / `stock-closing-5pct-analysis` / `long-kong-long`，否则按标题关键字（5pct、5%、龙头、涨停、尾盘）归类，其余 `other`。
- `generated_at`：文件名中最后一个 `YYYY-MM-DD_HH-MM`，否则用 mtime（`YYYY-MM-DD HH:MM`）。
- 本地目录不存在或为空时回落 GitHub API（`GITHUB_REPO`/`GITHUB_BRANCH`/`GITHUB_TOKEN`，树缓存 300s）；本地存在但为空时 GitHub 失败则返回空列表（source=local），完全无本地目录时 GitHub 失败返回 503。
- `/days`：按日期聚合 counts/kinds，倒序；附 `missing`（最近 7 个应有报告的交易日，15:30 前不含当天，以 trade_calendar 为准）。
- `/days/{date}`：日期格式非法 400，无报告 404。
- `/content`：日期/文件名校验（必须 `.md`、禁止 `/`、`\\`、`.`、`..`、NUL），路径 canonicalize 后必须位于报告根目录内；返回 size/chars/lines/content 等。
- `/search`：`q` 1~50 字符、`limit` 1~100，全文不区分大小写匹配，`date_hits` 为命中日期全集（不受 limit 截断），片段按字符切取（Unicode 安全）。

## 缓存
无 `@cached`；仅 GitHub 目录树有进程内 300s 缓存（与源一致）。

## 测试
- `cargo test report`：5 个单元测试通过（分类、日期来源、generated_at 取最后一个匹配、日期校验、Unicode 切片）。
- 冒烟（隔离 DB 副本）：`/days` → 62 天 / 183 份 / latest 2026-12-18 / source local；`/days/2026-11-03` 200；非法日期 400；不存在 404；`/content` 元数据正确；`../x.md` → 400；`/search?q=跌停&limit=2` → total 180 且 date_hits 为全集、items 截断为 2。

## oracle 对拍（3 个端点，0 差异）
同一报告目录与 DB 副本上比较 Rust HTTP 输出与 Python `app.routers.report`：
`/api/reports/days` ↔ `report_days()`、`/api/reports/days/2026-11-03` ↔ `report_day(...)`、
`/api/reports/content?date=2026-11-03&name=每日涨停情绪复盘_stock-skill_2026-11-03_22-30.md` ↔ `report_content(...)`。
全字段比对（含 62 天聚合、183 份总数、缺失日期提示、文件 mtime/size/chars/lines/content）**diffs = 0**。

## 差异 / 待确认
- GitHub 回落路径依赖网络与 token，未做端到端验证（本地目录存在时优先本地）。
- 无。

## 2026-12-30 复盘报告完整度补齐
- `/api/reports/days` 新增 `completeness`（应有交易日/覆盖/缺失/残缺/完整统计）与 `incomplete`（缺主报告类别的日期及缺失类型），`missing` 覆盖自最早报告月份起的全部缺失交易日；Reports 页面展示历史完整度与残缺日提示。
- 基于本地历史数据库真实结构化行情补齐 2026-09-01~10-19 期间缺失的 40 份报告（11 个缺日 33 份 + 5 个残缺日 7 份），2026-09-01~2026-12-30 共 81 个交易日全部具备三类主报告。
- 报告文件显式注明数据来源为本地历史行情数据库（不含新闻/指数点位），不虚构外部数据。
