# diary 模块迁移记录（复盘日记）

## 覆盖 API（10 条，全部 `diary:write`）
`POST|DELETE /api/diary`、`GET|DELETE /api/diary/entry/{date}`、`GET /api/diary/list`、
`GET /api/diary/moods`、`GET /api/diary/profit-series`、`POST /api/diary/auto-fill`、
`GET /api/diary/export?fmt=json|md|txt`、`POST /api/diary/import`。

## 实现
- `store.rs`：diary 表 CRUD（按 date 幂等 upsert、动态过滤 start/end/mood/tag、分页、导出、批量导入、清空）。
- `mod.rs`：DTO 默认值与校验（mood 白名单 400、rating 1~5 为 422、`profit_pct=""` 视为 None）；
  `auto-fill` 复用 `review::daily_overview` 与 `market_amount` 表；
  导出返回非 JSON 响应（`Content-Type` + `Content-Disposition`，json/md/txt 三种格式逐字对齐源格式）；
  导入支持 `_raw`/`_fmt` 文本（md `## YYYY-MM-DD`、txt `========== YYYY-MM-DD ==========`）解析，以及带 `date` 的原始行。

## 缓存
无 `@cached`。

## 测试
- `cargo test diary`：3 个单元测试（md/txt 文本导入解析、成交额格式化）。
- 冒烟（隔离 DB 副本）：保存、非法 mood 400、非法 rating 422、详情、分页列表、moods、profit-series、
  auto-fill、导出 json（响应头）与 md、md 导入 `imported=1`、删除与重复删除 404。

## oracle 对拍（3 个只读端点，0 差异）
同一 DB 副本上比较 Rust HTTP 输出与 Python `store` 函数：
`GET /api/diary/entry/20260924` ↔ `get_diary`；`GET /api/diary/list?page=1&page_size=5` ↔
`list_diaries(limit,offset)` + `count_diaries` 分页；`GET /api/diary/profit-series` ↔ `profit_series`。
全字段比对 **diffs = 0**。

## 差异 / 待确认
- `mood` 白名单错误文案中的集合顺序固定为标签顺序（Python set 的 join 顺序不确定）。

## HTTP 场景对拍（2026-12-24 晚，10 步 0 差异）
同一 DB 副本比较 Rust HTTP 与 Python TestClient：`POST /api/diary`（新建 + 同日更新）、
`GET /api/diary/entry/{date}`、`POST /api/diary/auto-fill`、`POST /api/diary/import`、
`GET /api/diary/list`、`DELETE /api/diary/entry/{date}`、`DELETE /api/diary` 全部一致。
修复：`store::save_diary` 在已存在时改用 UPDATE（原 `ON CONFLICT(date) DO UPDATE` 会消耗
AUTOINCREMENT 序号，导致后续新行 `id` 比源大 1）。校验文案已对齐 Pydantic（`rating` 等）。
