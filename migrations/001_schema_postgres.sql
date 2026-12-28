-- 由 migrations/001_schema.sql 生成的 PostgreSQL 版 schema（幂等 DDL）。
-- INTEGER → BIGINT（sqlx Any 使用 i64 绑定），REAL → DOUBLE PRECISION，自增主键 → BIGSERIAL。

CREATE TABLE IF NOT EXISTS "limit_up_pool" (
  "date" TEXT NOT NULL,
  "code" TEXT NOT NULL,
  "name" TEXT,
  "pct" DOUBLE PRECISION,
  "price" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  "float_mv" DOUBLE PRECISION,
  "total_mv" DOUBLE PRECISION,
  "turnover" DOUBLE PRECISION,
  "seal_amt" DOUBLE PRECISION,
  "first_seal" TEXT,
  "last_seal" TEXT,
  "break_count" BIGINT,
  "up_count" TEXT,
  "consecutive" BIGINT,
  "industry" TEXT,
  "up_reason" TEXT,
  PRIMARY KEY ("date", "code")
);

CREATE TABLE IF NOT EXISTS "break_pool" (
  "date" TEXT NOT NULL,
  "code" TEXT NOT NULL,
  "name" TEXT,
  "pct" DOUBLE PRECISION,
  "price" DOUBLE PRECISION,
  "limit_price" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  "float_mv" DOUBLE PRECISION,
  "total_mv" DOUBLE PRECISION,
  "turnover" DOUBLE PRECISION,
  "first_seal" TEXT,
  "break_count" BIGINT,
  "amplitude" DOUBLE PRECISION,
  "industry" TEXT,
  PRIMARY KEY ("date", "code")
);

CREATE TABLE IF NOT EXISTS "limit_down_pool" (
  "date" TEXT NOT NULL,
  "code" TEXT NOT NULL,
  "name" TEXT,
  "pct" DOUBLE PRECISION,
  "price" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  "float_mv" DOUBLE PRECISION,
  "total_mv" DOUBLE PRECISION,
  "turnover" DOUBLE PRECISION,
  "seal_amt" DOUBLE PRECISION,
  "seal_time" TEXT,
  "break_count" BIGINT,
  "industry" TEXT,
  PRIMARY KEY ("date", "code")
);

CREATE TABLE IF NOT EXISTS "daily_kline" (
  "code" TEXT NOT NULL,
  "date" TEXT NOT NULL,
  "open" DOUBLE PRECISION,
  "close" DOUBLE PRECISION,
  "high" DOUBLE PRECISION,
  "low" DOUBLE PRECISION,
  "volume" DOUBLE PRECISION,
  "turnover" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  PRIMARY KEY ("code", "date")
);

CREATE TABLE IF NOT EXISTS "backtest_runs" (
  "id" BIGSERIAL PRIMARY KEY,
  "strategy" TEXT,
  "date_from" TEXT,
  "date_to" TEXT,
  "params_json" TEXT,
  "metrics_json" TEXT,
  "created_at" TEXT
);

CREATE TABLE IF NOT EXISTS "meta" (
  "key" TEXT PRIMARY KEY,
  "value" TEXT
);

CREATE TABLE IF NOT EXISTS "market_amount" (
  "date" TEXT PRIMARY KEY,
  "sh_amount" DOUBLE PRECISION,
  "sz_amount" DOUBLE PRECISION,
  "total_amount" DOUBLE PRECISION
);

CREATE TABLE IF NOT EXISTS "market_snapshot" (
  "date" TEXT NOT NULL,
  "code" TEXT NOT NULL,
  "name" TEXT,
  "price" DOUBLE PRECISION,
  "pct" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  "volume" DOUBLE PRECISION,
  "turnover" DOUBLE PRECISION,
  "float_mv" DOUBLE PRECISION,
  "total_mv" DOUBLE PRECISION,
  "amplitude" DOUBLE PRECISION,
  PRIMARY KEY ("date", "code")
);

CREATE TABLE IF NOT EXISTS "stock_list" (
  "code" TEXT PRIMARY KEY,
  "name" TEXT,
  "market" TEXT,
  "updated" TEXT
);

CREATE TABLE IF NOT EXISTS "game_session" (
  "id" BIGSERIAL PRIMARY KEY,
  "code" TEXT NOT NULL,
  "name" TEXT,
  "capital" DOUBLE PRECISION,
  "days" BIGINT,
  "day_index" BIGINT,
  "position" BIGINT,
  "cash" DOUBLE PRECISION,
  "cost_basis" DOUBLE PRECISION,
  "status" TEXT,
  "start_date" TEXT,
  "end_date" TEXT,
  "final_assets" DOUBLE PRECISION,
  "final_ret_pct" DOUBLE PRECISION,
  "metrics_json" TEXT,
  "created_at" TEXT,
  "finished_at" TEXT,
  "mode" TEXT DEFAULT 'daily',
  "blind" BIGINT DEFAULT 1,
  "warm_start" BIGINT DEFAULT 20,
  "style" TEXT DEFAULT 'verdict'
);

CREATE TABLE IF NOT EXISTS "game_step" (
  "id" BIGSERIAL PRIMARY KEY,
  "session_id" BIGINT NOT NULL,
  "day" BIGINT NOT NULL,
  "date" TEXT,
  "close" DOUBLE PRECISION,
  "action" TEXT,
  "position" BIGINT,
  "cash" DOUBLE PRECISION,
  "assets" DOUBLE PRECISION,
  "realized" DOUBLE PRECISION,
  "predict" TEXT,
  "hit" BIGINT,
  UNIQUE ("session_id", "day")
);

CREATE TABLE IF NOT EXISTS "game_trade" (
  "id" BIGSERIAL PRIMARY KEY,
  "session_id" BIGINT NOT NULL,
  "buy_date" TEXT,
  "sell_date" TEXT,
  "buy_price" DOUBLE PRECISION,
  "sell_price" DOUBLE PRECISION,
  "shares" BIGINT,
  "pnl" DOUBLE PRECISION,
  "pnl_pct" DOUBLE PRECISION
);

CREATE TABLE IF NOT EXISTS "game_bar" (
  "session_id" BIGINT NOT NULL,
  "day" BIGINT NOT NULL,
  "date" TEXT,
  "open" DOUBLE PRECISION,
  "high" DOUBLE PRECISION,
  "low" DOUBLE PRECISION,
  "close" DOUBLE PRECISION,
  "volume" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  PRIMARY KEY ("session_id", "day")
);

CREATE TABLE IF NOT EXISTS "sector_fund_flow" (
  "date" TEXT NOT NULL,
  "biz" TEXT NOT NULL,
  "code" TEXT NOT NULL,
  "name" TEXT,
  "index_price" DOUBLE PRECISION,
  "pct" DOUBLE PRECISION,
  "main_net" DOUBLE PRECISION,
  "main_ratio" DOUBLE PRECISION,
  "super_net" DOUBLE PRECISION,
  "big_net" DOUBLE PRECISION,
  "mid_net" DOUBLE PRECISION,
  "small_net" DOUBLE PRECISION,
  "net_5d" DOUBLE PRECISION,
  "net_10d" DOUBLE PRECISION,
  PRIMARY KEY ("date", "biz", "code")
);

CREATE TABLE IF NOT EXISTS "track_pool" (
  "id" BIGSERIAL PRIMARY KEY,
  "code" TEXT NOT NULL,
  "name" TEXT,
  "zt_date" TEXT NOT NULL,
  "zt_close" DOUBLE PRECISION,
  "zt_open" DOUBLE PRECISION,
  "zt_low" DOUBLE PRECISION,
  "zt_volume" DOUBLE PRECISION,
  "zt_amount" DOUBLE PRECISION,
  "zt_turnover" DOUBLE PRECISION,
  "zt_consecutive" BIGINT,
  "zt_first_seal" TEXT,
  "zt_break_count" BIGINT,
  "zt_industry" TEXT,
  "support_close" DOUBLE PRECISION,
  "support_half" DOUBLE PRECISION,
  "support_open" DOUBLE PRECISION,
  "support_low" DOUBLE PRECISION,
  "status" TEXT DEFAULT 'watching',
  "days_since_zt" BIGINT DEFAULT 0,
  "latest_date" TEXT,
  "latest_close" DOUBLE PRECISION,
  "pull_pct" DOUBLE PRECISION,
  "vol_ratio" DOUBLE PRECISION,
  "avg_vol_ratio" DOUBLE PRECISION,
  "support_level" TEXT,
  "entry_signal" TEXT,
  "entry_score" DOUBLE PRECISION,
  "entry_price" DOUBLE PRECISION,
  "entry_stop" DOUBLE PRECISION,
  "latest_raw" DOUBLE PRECISION,
  "entry_raw" DOUBLE PRECISION,
  "entry_stop_raw" DOUBLE PRECISION,
  "entry_confirm" TEXT,
  "exit_date" TEXT,
  "exit_reason" TEXT,
  "meta_json" TEXT,
  "created_at" TEXT,
  "updated_at" TEXT,
  UNIQUE ("code", "zt_date")
);

CREATE TABLE IF NOT EXISTS "track_daily" (
  "track_id" BIGINT NOT NULL,
  "date" TEXT NOT NULL,
  "day_index" BIGINT NOT NULL,
  "open" DOUBLE PRECISION,
  "high" DOUBLE PRECISION,
  "low" DOUBLE PRECISION,
  "close" DOUBLE PRECISION,
  "volume" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  "turnover" DOUBLE PRECISION,
  "pull_pct" DOUBLE PRECISION,
  "vol_ratio" DOUBLE PRECISION,
  "above_support" TEXT,
  "lower_shadow" DOUBLE PRECISION,
  "is_doji" BIGINT DEFAULT 0,
  "is_staple" BIGINT DEFAULT 0,
  "above_ma5" BIGINT DEFAULT 0,
  "above_ma10" BIGINT DEFAULT 0,
  "is_fib_window" BIGINT DEFAULT 0,
  PRIMARY KEY ("track_id", "date")
);

CREATE TABLE IF NOT EXISTS "trade_calendar" (
  "cal_date" TEXT NOT NULL PRIMARY KEY,
  "is_open" BIGINT NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS "diary" (
  "id" BIGSERIAL PRIMARY KEY,
  "date" TEXT NOT NULL UNIQUE,
  "mood" TEXT,
  "rating" BIGINT,
  "market_note" TEXT,
  "trade_note" TEXT,
  "reflect" TEXT,
  "plan" TEXT,
  "tags" TEXT,
  "zt_count" BIGINT,
  "dt_count" BIGINT,
  "seal_rate" DOUBLE PRECISION,
  "total_amount" DOUBLE PRECISION,
  "created_at" TEXT,
  "updated_at" TEXT,
  "profit_pct" DOUBLE PRECISION
);

CREATE TABLE IF NOT EXISTS "portfolio" (
  "id" BIGSERIAL NOT NULL,
  "name" TEXT NOT NULL,
  "capital" DOUBLE PRECISION NOT NULL,
  "cash" DOUBLE PRECISION NOT NULL,
  "realized" DOUBLE PRECISION DEFAULT '0',
  "status" TEXT DEFAULT 'active',
  "created_at" TEXT,
  "updated_at" TEXT,
  PRIMARY KEY ("id")
);

CREATE TABLE IF NOT EXISTS "portfolio_position" (
  "id" BIGSERIAL NOT NULL,
  "portfolio_id" BIGINT NOT NULL,
  "code" TEXT NOT NULL,
  "name" TEXT,
  "kind" TEXT DEFAULT 'stock',
  "shares" BIGINT NOT NULL,
  "avg_cost" DOUBLE PRECISION NOT NULL,
  "last_price" DOUBLE PRECISION,
  "last_date" TEXT,
  "frac_shares" DOUBLE PRECISION DEFAULT 0,
  PRIMARY KEY ("id"),
  CONSTRAINT "uq_portfolio_position_pid_code" UNIQUE ("portfolio_id", "code")
);

CREATE TABLE IF NOT EXISTS "portfolio_trade" (
  "id" BIGSERIAL NOT NULL,
  "portfolio_id" BIGINT NOT NULL,
  "code" TEXT NOT NULL,
  "name" TEXT,
  "side" TEXT NOT NULL,
  "date" TEXT NOT NULL,
  "price" DOUBLE PRECISION NOT NULL,
  "shares" BIGINT NOT NULL,
  "amount" DOUBLE PRECISION NOT NULL,
  "fee" DOUBLE PRECISION DEFAULT '0' NOT NULL,
  "pnl" DOUBLE PRECISION,
  "created_at" TEXT,
  PRIMARY KEY ("id")
);

CREATE TABLE IF NOT EXISTS "portfolio_nav" (
  "portfolio_id" BIGINT NOT NULL,
  "date" TEXT NOT NULL,
  "nav" DOUBLE PRECISION NOT NULL,
  "cash" DOUBLE PRECISION,
  "position_value" DOUBLE PRECISION,
  PRIMARY KEY ("portfolio_id", "date")
);

CREATE TABLE IF NOT EXISTS "hot_rank_snapshot" (
  "snap_ts" VARCHAR(64) NOT NULL,
  "source" VARCHAR(64) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "rank" BIGINT,
  "name" VARCHAR(64),
  "rate" VARCHAR(64),
  "pct" DOUBLE PRECISION,
  "rank_chg" BIGINT,
  "hot_rank_chg" BIGINT,
  "price" DOUBLE PRECISION,
  PRIMARY KEY ("snap_ts", "source", "code")
);

CREATE TABLE IF NOT EXISTS "watchlist" (
  "id" BIGSERIAL NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "name" VARCHAR(64),
  "kind" VARCHAR(64) DEFAULT 'stock',
  "sort_order" BIGINT DEFAULT 0,
  "alert_pct_up" DOUBLE PRECISION,
  "alert_pct_down" DOUBLE PRECISION,
  "alert_price" DOUBLE PRECISION,
  "created_at" VARCHAR(64),
  "updated_at" VARCHAR(64),
  "alert_price_down" DOUBLE PRECISION,
  "alert_ma" BIGINT,
  "alert_ma_dir" TEXT DEFAULT 'both',
  "add_price" DOUBLE PRECISION,
  PRIMARY KEY ("id"),
  CONSTRAINT "uq_watchlist_code" UNIQUE ("code")
);

CREATE TABLE IF NOT EXISTS "yesterday_zt_perf" (
  "date" VARCHAR(64) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "name" VARCHAR(64),
  "price" DOUBLE PRECISION,
  "zt_price" DOUBLE PRECISION,
  "change_pct" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  "turnover_rate" DOUBLE PRECISION,
  "amplitude" DOUBLE PRECISION,
  "open_ratio" DOUBLE PRECISION,
  "yesterday_cont" DOUBLE PRECISION,
  "sector" VARCHAR(64),
  "zt_days" BIGINT,
  "zt_count" BIGINT,
  PRIMARY KEY ("date", "code")
);

CREATE TABLE IF NOT EXISTS "sector_fund_flow_cls" (
  "date" VARCHAR(64) NOT NULL,
  "biz" VARCHAR(64) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "name" VARCHAR(64),
  "index_price" DOUBLE PRECISION,
  "pct" DOUBLE PRECISION,
  "main_net" DOUBLE PRECISION,
  "main_ratio" DOUBLE PRECISION,
  "super_net" DOUBLE PRECISION,
  "big_net" DOUBLE PRECISION,
  "mid_net" DOUBLE PRECISION,
  "small_net" DOUBLE PRECISION,
  "net_5d" DOUBLE PRECISION,
  "net_10d" DOUBLE PRECISION,
  PRIMARY KEY ("date", "biz", "code")
);

CREATE TABLE IF NOT EXISTS "strategy_pick_perf" (
  "signal_date" VARCHAR(64) NOT NULL,
  "strategy" VARCHAR(64) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "name" VARCHAR(64),
  "mode" VARCHAR(64),
  "score" DOUBLE PRECISION,
  "tradeable" BIGINT,
  "cycle" VARCHAR(64),
  "meta_json" TEXT,
  "buy_date" VARCHAR(64),
  "sell_date" VARCHAR(64),
  "open_1" DOUBLE PRECISION,
  "close_1" DOUBLE PRECISION,
  "open_2" DOUBLE PRECISION,
  "close_2" DOUBLE PRECISION,
  "r_oo" DOUBLE PRECISION,
  "r_oc" DOUBLE PRECISION,
  "r_co" DOUBLE PRECISION,
  "r_cc" DOUBLE PRECISION,
  "status" VARCHAR(64),
  "created_at" VARCHAR(64),
  "updated_at" VARCHAR(64),
  "n_oo" DOUBLE PRECISION,
  "n_oc" DOUBLE PRECISION,
  "n_co" DOUBLE PRECISION,
  "n_cc" DOUBLE PRECISION,
  "untradable" BIGINT,
  "pending_reason" VARCHAR(32),
  PRIMARY KEY ("signal_date", "strategy", "code")
);

CREATE TABLE IF NOT EXISTS "pick_perf_snapshot" (
  "signal_date" VARCHAR(64) NOT NULL,
  "strategy" VARCHAR(64) NOT NULL,
  "cycle" VARCHAR(64),
  "signal_count" BIGINT,
  "tradeable_count" BIGINT,
  "empty_reason" TEXT,
  "env_json" TEXT,
  "created_at" VARCHAR(64),
  "updated_at" VARCHAR(64),
  PRIMARY KEY ("signal_date", "strategy")
);

CREATE TABLE IF NOT EXISTS "kline_year_stat" (
  "year" VARCHAR(8) NOT NULL,
  "dates" BIGINT,
  "codes" BIGINT,
  "rows" BIGINT,
  "refreshed_at" VARCHAR(32),
  PRIMARY KEY ("year")
);

CREATE TABLE IF NOT EXISTS "kline_year_code_cnt" (
  "year" VARCHAR(8) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "cnt" BIGINT NOT NULL,
  PRIMARY KEY ("year", "code")
);

CREATE TABLE IF NOT EXISTS "ff_cyb_weight" (
  "weight_date" VARCHAR(16) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "name" VARCHAR(64),
  "industry" VARCHAR(64),
  "weight" DOUBLE PRECISION,
  "rank" BIGINT,
  "updated_at" VARCHAR(32),
  PRIMARY KEY ("weight_date", "code")
);

CREATE TABLE IF NOT EXISTS "ff_amount_top" (
  "date" VARCHAR(16) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "name" VARCHAR(64),
  "rank" BIGINT,
  "price" DOUBLE PRECISION,
  "pct" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  "total_mv" DOUBLE PRECISION,
  "industry" VARCHAR(64),
  "updated_at" VARCHAR(32),
  PRIMARY KEY ("date", "code")
);

CREATE TABLE IF NOT EXISTS "stock_industry" (
  "code" VARCHAR(64) NOT NULL,
  "industry" VARCHAR(64),
  "updated_at" VARCHAR(32),
  PRIMARY KEY ("code")
);

CREATE TABLE IF NOT EXISTS "nt_stock_basic" (
  "ts_code" VARCHAR(16) NOT NULL,
  "name" VARCHAR(64),
  PRIMARY KEY ("ts_code")
);

CREATE TABLE IF NOT EXISTS "nt_shareholders" (
  "id" BIGSERIAL NOT NULL,
  "ts_code" VARCHAR(16) NOT NULL,
  "ann_date" VARCHAR(16),
  "end_date" VARCHAR(16) NOT NULL,
  "report_type" VARCHAR(32) DEFAULT 'TOP10',
  "holder_name" VARCHAR(128) NOT NULL,
  "hold_amount" DOUBLE PRECISION,
  "hold_ratio" DOUBLE PRECISION,
  "chg_amount" DOUBLE PRECISION,
  "rank" BIGINT,
  PRIMARY KEY ("id"),
  CONSTRAINT "uq_nt_holder_date_rpt" UNIQUE ("ts_code", "holder_name", "end_date", "report_type")
);

CREATE TABLE IF NOT EXISTS "nt_market_data" (
  "ts_code" VARCHAR(16) NOT NULL,
  "trade_date" VARCHAR(16) NOT NULL,
  "open" DOUBLE PRECISION,
  "close" DOUBLE PRECISION,
  "high" DOUBLE PRECISION,
  "low" DOUBLE PRECISION,
  "volume" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  CONSTRAINT "uq_nt_market_code_date" UNIQUE ("ts_code", "trade_date")
);

CREATE TABLE IF NOT EXISTS "nt_stock_fundamentals" (
  "ts_code" VARCHAR(16) NOT NULL,
  "curr_price" DOUBLE PRECISION,
  "total_mv" DOUBLE PRECISION,
  "pe_ttm" DOUBLE PRECISION,
  "pe_dyn" DOUBLE PRECISION,
  "pb" DOUBLE PRECISION,
  "roe" DOUBLE PRECISION,
  "revenue_growth" DOUBLE PRECISION,
  "net_profit_growth" DOUBLE PRECISION,
  "gross_margin" DOUBLE PRECISION,
  "net_margin" DOUBLE PRECISION,
  "div_rate" DOUBLE PRECISION,
  "update_date" VARCHAR(16),
  PRIMARY KEY ("ts_code")
);

CREATE TABLE IF NOT EXISTS "nt_positions_analysis" (
  "id" BIGSERIAL NOT NULL,
  "ts_code" VARCHAR(16) NOT NULL,
  "holder_name" VARCHAR(128) NOT NULL,
  "period_end" VARCHAR(16) NOT NULL,
  "hold_amount" DOUBLE PRECISION,
  "est_cost" DOUBLE PRECISION,
  "est_cost_opt" DOUBLE PRECISION,
  "est_cost_con" DOUBLE PRECISION,
  "cost_source" VARCHAR(32),
  "confidence" VARCHAR(8),
  "curr_price" DOUBLE PRECISION,
  "profit_rate" DOUBLE PRECISION,
  "profit_rate_opt" DOUBLE PRECISION,
  "profit_rate_con" DOUBLE PRECISION,
  "status" VARCHAR(32),
  "first_buy_date" VARCHAR(16),
  "change_analysis" TEXT,
  "is_latest" BIGINT DEFAULT '0',
  "update_time" VARCHAR(32),
  PRIMARY KEY ("id")
);

CREATE TABLE IF NOT EXISTS "nt_corporate_actions" (
  "ts_code" VARCHAR(16) NOT NULL,
  "ex_date" VARCHAR(16) NOT NULL,
  "bonus_ratio" DOUBLE PRECISION,
  "transfer_ratio" DOUBLE PRECISION,
  "cash_dividend" DOUBLE PRECISION,
  "rights_ratio" DOUBLE PRECISION,
  "rights_price" DOUBLE PRECISION,
  "ann_date" VARCHAR(16),
  CONSTRAINT "uq_ca_code_date" UNIQUE ("ts_code", "ex_date")
);

CREATE TABLE IF NOT EXISTS "nt_history_cost" (
  "ts_code" VARCHAR(16) NOT NULL,
  "holder_name" VARCHAR(128) NOT NULL,
  "hist_cost" DOUBLE PRECISION,
  "total_invest" DOUBLE PRECISION,
  "total_shares" DOUBLE PRECISION,
  "first_buy_date" VARCHAR(16),
  "calc_date" VARCHAR(32),
  "basis_date" VARCHAR(16),
  CONSTRAINT "uq_nt_hist_cost_key" UNIQUE ("ts_code", "holder_name")
);

CREATE TABLE IF NOT EXISTS "bank_rsi_daily" (
  "ts_code" VARCHAR(16) NOT NULL,
  "trade_date" VARCHAR(16) NOT NULL,
  "close" DOUBLE PRECISION,
  "open" DOUBLE PRECISION,
  "rsi" DOUBLE PRECISION,
  "price_change" DOUBLE PRECISION,
  "rsi_change" DOUBLE PRECISION,
  "trend_status" VARCHAR(16),
  "name" VARCHAR(64),
  CONSTRAINT "uq_rsi_code_date" UNIQUE ("ts_code", "trade_date")
);

CREATE TABLE IF NOT EXISTS "watchlist_group" (
  "id" BIGSERIAL NOT NULL,
  "name" VARCHAR(64) NOT NULL,
  "sort_order" BIGINT DEFAULT 0,
  "created_at" VARCHAR(64),
  "updated_at" VARCHAR(64),
  PRIMARY KEY ("id")
);

CREATE TABLE IF NOT EXISTS "watchlist_group_item" (
  "id" BIGSERIAL NOT NULL,
  "group_id" BIGINT NOT NULL,
  "watchlist_id" BIGINT NOT NULL,
  "sort_order" BIGINT DEFAULT 0,
  "created_at" VARCHAR(64),
  PRIMARY KEY ("id"),
  CONSTRAINT "uq_watchlist_group_item" UNIQUE ("group_id", "watchlist_id")
);

CREATE TABLE IF NOT EXISTS "users" (
  "id" BIGSERIAL NOT NULL,
  "username" VARCHAR(64) NOT NULL,
  "email" VARCHAR(128) NOT NULL,
  "password_hash" VARCHAR(256) NOT NULL,
  "role" VARCHAR(32) DEFAULT 'viewer',
  "status" VARCHAR(16) DEFAULT 'active',
  "display_name" VARCHAR(64),
  "is_builtin" BIGINT DEFAULT '0',
  "last_login_at" VARCHAR(64),
  "created_at" VARCHAR(64),
  "updated_at" VARCHAR(64),
  PRIMARY KEY ("id"),
  CONSTRAINT "uq_users_username" UNIQUE ("username"),
  CONSTRAINT "uq_users_email" UNIQUE ("email")
);

CREATE TABLE IF NOT EXISTS "auth_session" (
  "token_hash" VARCHAR(64) NOT NULL,
  "user_id" BIGINT NOT NULL,
  "expires_at" VARCHAR(64) NOT NULL,
  "created_at" VARCHAR(64),
  PRIMARY KEY ("token_hash")
);

CREATE TABLE IF NOT EXISTS "call_auction_snapshot" (
  "date" VARCHAR(64) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "name" VARCHAR(64),
  "price" DOUBLE PRECISION,
  "pre_close" DOUBLE PRECISION,
  "gap_pct" DOUBLE PRECISION,
  "vol" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  "turnover" DOUBLE PRECISION,
  "volume_ratio" DOUBLE PRECISION,
  "captured_at" VARCHAR(64),
  "float_mv" DOUBLE PRECISION,
  "free_float_mv" DOUBLE PRECISION,
  PRIMARY KEY ("date", "code")
);

CREATE TABLE IF NOT EXISTS "cb_volume_pool" (
  "date" VARCHAR(64) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "name" VARCHAR(64),
  "market" BIGINT,
  "stock_code" VARCHAR(64),
  "stock_name" VARCHAR(64),
  "stock_market" BIGINT,
  "price" DOUBLE PRECISION,
  "pct" DOUBLE PRECISION,
  "amount" DOUBLE PRECISION,
  "volume" DOUBLE PRECISION,
  "ratio" DOUBLE PRECISION,
  PRIMARY KEY ("date", "code")
);

CREATE TABLE IF NOT EXISTS "cls_industry_board_snapshot" (
  "snap_ts" VARCHAR(64) NOT NULL,
  "code" VARCHAR(64) NOT NULL,
  "name" VARCHAR(64),
  "pct" DOUBLE PRECISION,
  "main_net" DOUBLE PRECISION,
  "up_count" BIGINT,
  "down_count" BIGINT,
  "limit_up_num" BIGINT,
  "limit_down_num" BIGINT,
  "leader_code" VARCHAR(64),
  "leader_name" VARCHAR(64),
  "leader_pct" DOUBLE PRECISION,
  PRIMARY KEY ("snap_ts", "code")
);

CREATE TABLE IF NOT EXISTS "call_auction_daily_stat" (
  "date" VARCHAR(64) NOT NULL,
  "count" BIGINT,
  "avg_gap" DOUBLE PRECISION,
  "gap_up" BIGINT,
  "gap_down" BIGINT,
  "total_amount" DOUBLE PRECISION,
  "total_vol" DOUBLE PRECISION,
  PRIMARY KEY ("date")
);

-- 索引（与 SQLite schema 一致）
CREATE INDEX IF NOT EXISTS "idx_sector_biz_code_date" ON "sector_fund_flow" ("biz", "code", "date");
CREATE INDEX IF NOT EXISTS "idx_daily_kline_date" ON "daily_kline" ("date");
CREATE INDEX IF NOT EXISTS "idx_sector_biz_code_date_cls" ON "sector_fund_flow_cls" ("biz", "code", "date");
CREATE INDEX IF NOT EXISTS "idx_pick_perf_signal_date" ON "strategy_pick_perf" ("signal_date");
CREATE INDEX IF NOT EXISTS "idx_daily_kline_date_amount" ON "daily_kline" ("date", "amount");
CREATE INDEX IF NOT EXISTS "idx_pick_perf_code_date" ON "strategy_pick_perf" ("code", "signal_date");
CREATE INDEX IF NOT EXISTS "idx_pick_perf_list" ON "strategy_pick_perf" ("signal_date", "strategy", "score");
CREATE INDEX IF NOT EXISTS "idx_hot_rank_code_ts" ON "hot_rank_snapshot" ("code", "source", "snap_ts");
CREATE INDEX IF NOT EXISTS "idx_portfolio_trade_pid" ON "portfolio_trade" ("portfolio_id", "id");
CREATE INDEX IF NOT EXISTS "idx_watchlist_sort" ON "watchlist" ("sort_order", "id");
CREATE INDEX IF NOT EXISTS "idx_game_trade_session" ON "game_trade" ("session_id");
CREATE INDEX IF NOT EXISTS "idx_track_pool_status" ON "track_pool" ("status");
CREATE UNIQUE INDEX IF NOT EXISTS "idx_nt_holder_unique" ON "nt_shareholders" ("ts_code", "holder_name", "end_date", "report_type");
CREATE INDEX IF NOT EXISTS "idx_nt_holder_code" ON "nt_shareholders" ("ts_code");
CREATE INDEX IF NOT EXISTS "idx_nt_holder_end" ON "nt_shareholders" ("end_date");
CREATE INDEX IF NOT EXISTS "idx_nt_holder_rpt" ON "nt_shareholders" ("report_type");
CREATE INDEX IF NOT EXISTS "idx_nt_mkt_code_date" ON "nt_market_data" ("ts_code", "trade_date");
CREATE INDEX IF NOT EXISTS "idx_nt_pos_holder" ON "nt_positions_analysis" ("holder_name");
CREATE INDEX IF NOT EXISTS "idx_nt_pos_conf" ON "nt_positions_analysis" ("confidence");
CREATE INDEX IF NOT EXISTS "idx_nt_pos_latest" ON "nt_positions_analysis" ("is_latest");
CREATE INDEX IF NOT EXISTS "idx_nt_pos_code" ON "nt_positions_analysis" ("ts_code");
CREATE INDEX IF NOT EXISTS "idx_ca_code" ON "nt_corporate_actions" ("ts_code");
CREATE INDEX IF NOT EXISTS "idx_nt_hist_code" ON "nt_history_cost" ("ts_code");
CREATE INDEX IF NOT EXISTS "idx_rsi_code_date" ON "bank_rsi_daily" ("ts_code", "trade_date");
CREATE INDEX IF NOT EXISTS "idx_watchlist_group_item_watchlist" ON "watchlist_group_item" ("watchlist_id");
CREATE INDEX IF NOT EXISTS "idx_watchlist_group_item_group" ON "watchlist_group_item" ("group_id");
CREATE INDEX IF NOT EXISTS "idx_auth_session_user" ON "auth_session" ("user_id");
CREATE INDEX IF NOT EXISTS "idx_call_auction_code_date" ON "call_auction_snapshot" ("code", "date");
CREATE INDEX IF NOT EXISTS "idx_cb_volume_code_date" ON "cb_volume_pool" ("code", "date");
CREATE INDEX IF NOT EXISTS "idx_cls_industry_snap_ts" ON "cls_industry_board_snapshot" ("snap_ts");

CREATE TABLE IF NOT EXISTS "call_auction_validation_cache" (
  "max_dates" BIGINT NOT NULL,
  "engine_version" BIGINT NOT NULL DEFAULT 1,
  "computed_at" VARCHAR(64) NOT NULL,
  "data_sig" VARCHAR(160),
  "payload" TEXT NOT NULL,
  PRIMARY KEY ("max_dates")
);

CREATE TABLE IF NOT EXISTS "adj_factor" (
  "code" VARCHAR(64) NOT NULL,
  "date" VARCHAR(8) NOT NULL,
  "factor" DOUBLE PRECISION NOT NULL,
  "source" VARCHAR(16),
  "updated_at" VARCHAR(32),
  PRIMARY KEY ("code", "date")
);

CREATE TABLE IF NOT EXISTS "wencai_favorite" (
  "id" BIGSERIAL NOT NULL,
  "user_id" BIGINT NOT NULL DEFAULT 0,
  "question" TEXT NOT NULL,
  "query_type" VARCHAR(16) NOT NULL DEFAULT 'stock',
  "question_hash" VARCHAR(64) NOT NULL,
  "note" VARCHAR(200),
  "created_at" VARCHAR(64) NOT NULL,
  PRIMARY KEY ("id"),
  CONSTRAINT "uq_wencai_favorite" UNIQUE ("user_id", "question_hash")
);
CREATE INDEX IF NOT EXISTS idx_wencai_favorite_user ON wencai_favorite(user_id);
CREATE TABLE IF NOT EXISTS "wencai_subscription" (
  "id" BIGSERIAL NOT NULL,
  "user_id" BIGINT NOT NULL DEFAULT 0,
  "name" VARCHAR(120) NOT NULL DEFAULT '',
  "question" TEXT NOT NULL,
  "query_type" VARCHAR(16) NOT NULL DEFAULT 'stock',
  "question_hash" VARCHAR(64) NOT NULL,
  "enabled" BIGINT NOT NULL DEFAULT 1,
  "last_run_date" VARCHAR(16),
  "last_status" VARCHAR(24),
  "last_message" TEXT,
  "last_row_count" BIGINT NOT NULL DEFAULT 0,
  "created_at" VARCHAR(64) NOT NULL,
  "updated_at" VARCHAR(64) NOT NULL,
  PRIMARY KEY ("id"),
  CONSTRAINT "uq_wencai_subscription" UNIQUE ("user_id", "question_hash")
);
CREATE INDEX IF NOT EXISTS idx_wencai_subscription_enabled ON wencai_subscription(enabled);
CREATE TABLE IF NOT EXISTS "wencai_subscription_run" (
  "id" BIGSERIAL NOT NULL,
  "subscription_id" BIGINT NOT NULL,
  "trade_date" VARCHAR(16) NOT NULL,
  "question" TEXT NOT NULL,
  "query_type" VARCHAR(16) NOT NULL DEFAULT 'stock',
  "status" VARCHAR(24) NOT NULL,
  "row_count" BIGINT NOT NULL DEFAULT 0,
  "picked_count" BIGINT NOT NULL DEFAULT 0,
  "attempts" BIGINT NOT NULL DEFAULT 0,
  "message" TEXT,
  "started_at" VARCHAR(64),
  "finished_at" VARCHAR(64),
  PRIMARY KEY ("id"),
  CONSTRAINT "uq_wencai_subscription_run" UNIQUE ("subscription_id", "trade_date")
);
CREATE INDEX IF NOT EXISTS idx_wencai_subscription_run_date ON wencai_subscription_run(trade_date);
CREATE TABLE IF NOT EXISTS "wencai_subscription_pick" (
  "id" BIGSERIAL NOT NULL,
  "run_id" BIGINT NOT NULL,
  "subscription_id" BIGINT NOT NULL,
  "trade_date" VARCHAR(16) NOT NULL,
  "code" VARCHAR(16) NOT NULL,
  "name" VARCHAR(120) NOT NULL DEFAULT '',
  "pick_price" DOUBLE PRECISION,
  "change_pct" DOUBLE PRECISION,
  "extra_json" TEXT,
  "created_at" VARCHAR(64) NOT NULL,
  PRIMARY KEY ("id"),
  CONSTRAINT "uq_wencai_subscription_pick" UNIQUE ("run_id", "code")
);
CREATE INDEX IF NOT EXISTS idx_wencai_subscription_pick_sub ON wencai_subscription_pick(subscription_id, trade_date);
