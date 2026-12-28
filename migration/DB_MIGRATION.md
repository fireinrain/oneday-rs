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
- 真实容器：MySQL 8 / PostgreSQL 17 启动自动建 54 表并写入 `schema_version=2`；逻辑备份 zip 恢复后 54 表、用户与 meta 数据完整。


## 存量库/跨库命令行工具（对齐 Python scripts）
- `oneday-rs migrate-db --from URL --to URL`（`src/db_migrate.rs`）：对应 `backend/scripts/migrate_db.py`。源/目标支持 SQLite/MySQL/PostgreSQL 任意互迁；目标库按当前方言自动建表/补列/补索引；按表流式读取并分批写入，SQLite/PG 用 `ON CONFLICT DO NOTHING`、MySQL 用 `ON DUPLICATE KEY UPDATE 首列=首列` 跳过唯一冲突（可重复执行/断点续跑）；仅复制源/目标都存在且属于业务 schema 的列，废弃表/列跳过并在总结打印；迁移后逐表 count 校验；PostgreSQL 迁移后按 `pg_get_serial_sequence` + `MAX(pk)` 重置自增序列。
- `oneday-rs migrate-kline-to-raw` / `oneday-rs migrate-nt-kline-to-raw`：分别对应 `scripts/migrate_kline_to_raw.py` 与 `scripts/migrate_nt_kline_to_raw.py`，支持 `--codes`/`--limit`/`--dry-run`/`--drop-failed`/`--log-every`/`--no-analyze`；逐票替换改为单事务 `DELETE + upsert_many`（`db::replace_rows`），失败整体回滚；`workers` 使用 `futures::buffered` 并发且输出顺序稳定。
- 离线测试：`src/db_migrate.rs` 的 `sqlite_to_sqlite_schema_copy_verify_and_conflict_skip`（建表、冲突保留旧值、幂等重跑、同源拒绝）；`price_migrate::tests::ensure_and_start_noop_and_run_all_state_transitions`（无存量返回 false 保持 idle；仅 nt 存量 `run_all` 跳过 daily；`ensure_and_start` 置 running/daily_kline 并后台完成到 done/raw；再次调用 false）。
