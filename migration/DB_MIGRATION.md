# 数据库自动无痛迁移设计（Q-008）

## 目标
- 存量 SQLite 库（如 1.8GB `stock.db`）升级到新版本时，不清库、不改已有列类型、不丢数据。
- 同一套迁移逻辑在 SQLite / MySQL 8 / PostgreSQL 17 上通用。
- 每次启动幂等执行；失败时中止启动，不带着半迁移 schema 对外服务。

## 启动迁移流水线（`src/db.rs::init_db`）
1. **选择方言**：由 `STOCK_DATABASE_URL` 判定 sqlite / mysql / postgresql（兼容 `+driver` 写法并归一化）。
2. **应用基线 DDL**：`apply_table_schema` 执行对应方言 schema 中的 `CREATE TABLE IF NOT EXISTS`（MySQL 索引内联在表定义内）。已有表不受影响。
3. **存量库兼容迁移**：`migrate_legacy`（对齐 Python `db.migrate()`）：
   - `MIGRATE_ADD`：逐表逐列检查 `information_schema` / `PRAGMA table_info`，缺失则 `ALTER TABLE ... ADD COLUMN`（PostgreSQL 的 `REAL` 自动转 `DOUBLE PRECISION`）；新列带默认值时旧行自动回填。
   - `MIGRATE_DROP_INDEX` / `MIGRATE_DROP_COLUMN` / `MIGRATE_DROP_TABLE`：仅清理已登记废弃对象（如 `signals` 表、`track_pool.archived`）；删除失败记 warning、不阻断启动。
4. **补建索引**：`apply_index_schema` 执行 `CREATE [UNIQUE] INDEX IF NOT EXISTS`（MySQL 索引已在第 2 步内联创建）。
5. **热点索引兜底**：`ensure_indexes` 按 `ENSURE_INDEXES` 清单检查表/索引是否存在，缺则创建；列尚不存在时跳过（对齐 Python）。
6. **版本记录**：`meta.schema_version` 写入 `SCHEMA_VERSION`（当前 `2`）；旧库首次升级后写入，后续启动可直接识别版本。

## 新增迁移的约定
1. `migrations/001_schema.sql` 为最新全量 schema；同步更新 `001_schema_mysql.sql`、`001_schema_postgres.sql`。
2. 新增列/索引时：
   - 新库：直接改三份 schema。
   - 旧库：在 `MIGRATE_ADD` / `ENSURE_INDEXES` 登记（列用可空或带默认值，保证旧行可读）。
3. 提升 `SCHEMA_VERSION`；若需要复杂数据回填，新增按版本执行的迁移步骤，必须幂等且保留备份能力。
4. 运行 `cargo test`（含 `legacy_schema_auto_migrates_without_data_loss`），并用旧库副本启动验证。
5. 变更前先备份：SQLite 直接复制 `stock.db`；MySQL/PostgreSQL 通过 `/api/data/backup` 导出逻辑备份 zip。

## 升级前建议
- SQLite：迁移只做 `ALTER TABLE ADD/DROP COLUMN`、建/删索引，不重写全表；仍建议升级前停服并保留 `stock.db` 副本。
- MySQL / PostgreSQL：DDL 为在线元数据操作；恢复逻辑备份时先执行 `schema.sql` 再执行 `data.sql`（PostgreSQL 末尾包含 `setval` 重置自增序列）。

## 测试证据
- 单测 `db::tests::legacy_schema_auto_migrates_without_data_loss`：旧表补 `diary.profit_pct`、删 `track_pool.archived` 与旧索引、删 `signals` 表、补建 `idx_daily_kline_date`、原数据保留、二次执行幂等。
- 真实容器：MySQL 8 / PostgreSQL 17 启动自动建 49 表并写入 `schema_version=2`；逻辑备份 zip 恢复后 49 表、用户与 meta 数据完整。
