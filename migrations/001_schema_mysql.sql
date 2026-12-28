-- 由 migrations/001_schema.sql 生成的 MySQL 8 / MariaDB 版 schema（幂等 DDL）。
-- 索引已内联到 CREATE TABLE，避免 MySQL 不支持 CREATE INDEX IF NOT EXISTS。

CREATE TABLE IF NOT EXISTS `limit_up_pool` (
  `date` VARCHAR(191) NOT NULL,
  `code` VARCHAR(191) NOT NULL,
  `name` LONGTEXT,
  `pct` DOUBLE,
  `price` DOUBLE,
  `amount` DOUBLE,
  `float_mv` DOUBLE,
  `total_mv` DOUBLE,
  `turnover` DOUBLE,
  `seal_amt` DOUBLE,
  `first_seal` LONGTEXT,
  `last_seal` LONGTEXT,
  `break_count` BIGINT,
  `up_count` LONGTEXT,
  `consecutive` BIGINT,
  `industry` LONGTEXT,
  `up_reason` LONGTEXT,
  PRIMARY KEY (`date`, `code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `break_pool` (
  `date` VARCHAR(191) NOT NULL,
  `code` VARCHAR(191) NOT NULL,
  `name` LONGTEXT,
  `pct` DOUBLE,
  `price` DOUBLE,
  `limit_price` DOUBLE,
  `amount` DOUBLE,
  `float_mv` DOUBLE,
  `total_mv` DOUBLE,
  `turnover` DOUBLE,
  `first_seal` LONGTEXT,
  `break_count` BIGINT,
  `amplitude` DOUBLE,
  `industry` LONGTEXT,
  PRIMARY KEY (`date`, `code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `limit_down_pool` (
  `date` VARCHAR(191) NOT NULL,
  `code` VARCHAR(191) NOT NULL,
  `name` LONGTEXT,
  `pct` DOUBLE,
  `price` DOUBLE,
  `amount` DOUBLE,
  `float_mv` DOUBLE,
  `total_mv` DOUBLE,
  `turnover` DOUBLE,
  `seal_amt` DOUBLE,
  `seal_time` LONGTEXT,
  `break_count` BIGINT,
  `industry` LONGTEXT,
  PRIMARY KEY (`date`, `code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `daily_kline` (
  `code` VARCHAR(191) NOT NULL,
  `date` VARCHAR(191) NOT NULL,
  `open` DOUBLE,
  `close` DOUBLE,
  `high` DOUBLE,
  `low` DOUBLE,
  `volume` DOUBLE,
  `turnover` DOUBLE,
  `amount` DOUBLE,
  PRIMARY KEY (`code`, `date`),
  KEY `idx_daily_kline_date` (`date`),
  KEY `idx_daily_kline_date_amount` (`date`, `amount`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `backtest_runs` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `strategy` LONGTEXT,
  `date_from` LONGTEXT,
  `date_to` LONGTEXT,
  `params_json` LONGTEXT,
  `metrics_json` LONGTEXT,
  `created_at` LONGTEXT,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `meta` (
  `key` VARCHAR(191),
  `value` LONGTEXT,
  PRIMARY KEY (`key`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `market_amount` (
  `date` VARCHAR(191),
  `sh_amount` DOUBLE,
  `sz_amount` DOUBLE,
  `total_amount` DOUBLE,
  PRIMARY KEY (`date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `market_snapshot` (
  `date` VARCHAR(191) NOT NULL,
  `code` VARCHAR(191) NOT NULL,
  `name` LONGTEXT,
  `price` DOUBLE,
  `pct` DOUBLE,
  `amount` DOUBLE,
  `volume` DOUBLE,
  `turnover` DOUBLE,
  `float_mv` DOUBLE,
  `total_mv` DOUBLE,
  `amplitude` DOUBLE,
  PRIMARY KEY (`date`, `code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `stock_list` (
  `code` VARCHAR(191),
  `name` LONGTEXT,
  `market` LONGTEXT,
  `updated` LONGTEXT,
  PRIMARY KEY (`code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `game_session` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `code` LONGTEXT NOT NULL,
  `name` LONGTEXT,
  `capital` DOUBLE,
  `days` BIGINT,
  `day_index` BIGINT,
  `position` BIGINT,
  `cash` DOUBLE,
  `cost_basis` DOUBLE,
  `status` LONGTEXT,
  `start_date` LONGTEXT,
  `end_date` LONGTEXT,
  `final_assets` DOUBLE,
  `final_ret_pct` DOUBLE,
  `metrics_json` LONGTEXT,
  `created_at` LONGTEXT,
  `finished_at` LONGTEXT,
  `mode` VARCHAR(191) DEFAULT 'daily',
  `blind` BIGINT DEFAULT 1,
  `warm_start` BIGINT DEFAULT 20,
  `style` VARCHAR(191) DEFAULT 'verdict',
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `game_step` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `session_id` BIGINT NOT NULL,
  `day` BIGINT NOT NULL,
  `date` LONGTEXT,
  `close` DOUBLE,
  `action` LONGTEXT,
  `position` BIGINT,
  `cash` DOUBLE,
  `assets` DOUBLE,
  `realized` DOUBLE,
  `predict` LONGTEXT,
  `hit` BIGINT,
  UNIQUE (`session_id`, `day`),
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `game_trade` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `session_id` BIGINT NOT NULL,
  `buy_date` LONGTEXT,
  `sell_date` LONGTEXT,
  `buy_price` DOUBLE,
  `sell_price` DOUBLE,
  `shares` BIGINT,
  `pnl` DOUBLE,
  `pnl_pct` DOUBLE,
  PRIMARY KEY (`id`),
  KEY `idx_game_trade_session` (`session_id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `game_bar` (
  `session_id` BIGINT NOT NULL,
  `day` BIGINT NOT NULL,
  `date` LONGTEXT,
  `open` DOUBLE,
  `high` DOUBLE,
  `low` DOUBLE,
  `close` DOUBLE,
  `volume` DOUBLE,
  `amount` DOUBLE,
  PRIMARY KEY (`session_id`, `day`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `sector_fund_flow` (
  `date` VARCHAR(191) NOT NULL,
  `biz` VARCHAR(191) NOT NULL,
  `code` VARCHAR(191) NOT NULL,
  `name` LONGTEXT,
  `index_price` DOUBLE,
  `pct` DOUBLE,
  `main_net` DOUBLE,
  `main_ratio` DOUBLE,
  `super_net` DOUBLE,
  `big_net` DOUBLE,
  `mid_net` DOUBLE,
  `small_net` DOUBLE,
  `net_5d` DOUBLE,
  `net_10d` DOUBLE,
  PRIMARY KEY (`date`, `biz`, `code`),
  KEY `idx_sector_biz_code_date` (`biz`, `code`, `date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `track_pool` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `code` VARCHAR(191) NOT NULL,
  `name` LONGTEXT,
  `zt_date` VARCHAR(191) NOT NULL,
  `zt_close` DOUBLE,
  `zt_open` DOUBLE,
  `zt_low` DOUBLE,
  `zt_volume` DOUBLE,
  `zt_amount` DOUBLE,
  `zt_turnover` DOUBLE,
  `zt_consecutive` BIGINT,
  `zt_first_seal` LONGTEXT,
  `zt_break_count` BIGINT,
  `zt_industry` LONGTEXT,
  `support_close` DOUBLE,
  `support_half` DOUBLE,
  `support_open` DOUBLE,
  `support_low` DOUBLE,
  `status` VARCHAR(191) DEFAULT 'watching',
  `days_since_zt` BIGINT DEFAULT 0,
  `latest_date` LONGTEXT,
  `latest_close` DOUBLE,
  `pull_pct` DOUBLE,
  `vol_ratio` DOUBLE,
  `avg_vol_ratio` DOUBLE,
  `support_level` LONGTEXT,
  `entry_signal` LONGTEXT,
  `entry_score` DOUBLE,
  `entry_price` DOUBLE,
  `entry_stop` DOUBLE,
  `latest_raw` DOUBLE,
  `entry_raw` DOUBLE,
  `entry_stop_raw` DOUBLE,
  `entry_confirm` LONGTEXT,
  `exit_date` LONGTEXT,
  `exit_reason` LONGTEXT,
  `meta_json` LONGTEXT,
  `created_at` LONGTEXT,
  `updated_at` LONGTEXT,
  UNIQUE (`code`, `zt_date`),
  PRIMARY KEY (`id`),
  KEY `idx_track_pool_status` (`status`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `track_daily` (
  `track_id` BIGINT NOT NULL,
  `date` VARCHAR(191) NOT NULL,
  `day_index` BIGINT NOT NULL,
  `open` DOUBLE,
  `high` DOUBLE,
  `low` DOUBLE,
  `close` DOUBLE,
  `volume` DOUBLE,
  `amount` DOUBLE,
  `turnover` DOUBLE,
  `pull_pct` DOUBLE,
  `vol_ratio` DOUBLE,
  `above_support` LONGTEXT,
  `lower_shadow` DOUBLE,
  `is_doji` BIGINT DEFAULT 0,
  `is_staple` BIGINT DEFAULT 0,
  `above_ma5` BIGINT DEFAULT 0,
  `above_ma10` BIGINT DEFAULT 0,
  `is_fib_window` BIGINT DEFAULT 0,
  PRIMARY KEY (`track_id`, `date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `trade_calendar` (
  `cal_date` VARCHAR(191) NOT NULL,
  `is_open` BIGINT NOT NULL DEFAULT 1,
  PRIMARY KEY (`cal_date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `diary` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `date` VARCHAR(191) NOT NULL UNIQUE,
  `mood` LONGTEXT,
  `rating` BIGINT,
  `market_note` LONGTEXT,
  `trade_note` LONGTEXT,
  `reflect` LONGTEXT,
  `plan` LONGTEXT,
  `tags` LONGTEXT,
  `zt_count` BIGINT,
  `dt_count` BIGINT,
  `seal_rate` DOUBLE,
  `total_amount` DOUBLE,
  `created_at` LONGTEXT,
  `updated_at` LONGTEXT,
  `profit_pct` DOUBLE,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `portfolio` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `name` LONGTEXT NOT NULL,
  `capital` DOUBLE NOT NULL,
  `cash` DOUBLE NOT NULL,
  `realized` DOUBLE DEFAULT 0,
  `status` VARCHAR(191) DEFAULT 'active',
  `created_at` LONGTEXT,
  `updated_at` LONGTEXT,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `portfolio_position` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `portfolio_id` BIGINT NOT NULL,
  `code` VARCHAR(191) NOT NULL,
  `name` LONGTEXT,
  `kind` VARCHAR(191) DEFAULT 'stock',
  `shares` BIGINT NOT NULL,
  `avg_cost` DOUBLE NOT NULL,
  `last_price` DOUBLE,
  `last_date` LONGTEXT,
  `frac_shares` DOUBLE DEFAULT 0,
  PRIMARY KEY (`id`),
  CONSTRAINT `uq_portfolio_position_pid_code` UNIQUE (`portfolio_id`, `code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `portfolio_trade` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `portfolio_id` BIGINT NOT NULL,
  `code` LONGTEXT NOT NULL,
  `name` LONGTEXT,
  `side` LONGTEXT NOT NULL,
  `date` LONGTEXT NOT NULL,
  `price` DOUBLE NOT NULL,
  `shares` BIGINT NOT NULL,
  `amount` DOUBLE NOT NULL,
  `fee` DOUBLE DEFAULT 0 NOT NULL,
  `pnl` DOUBLE,
  `created_at` LONGTEXT,
  PRIMARY KEY (`id`),
  KEY `idx_portfolio_trade_pid` (`portfolio_id`, `id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `portfolio_nav` (
  `portfolio_id` BIGINT NOT NULL,
  `date` VARCHAR(191) NOT NULL,
  `nav` DOUBLE NOT NULL,
  `cash` DOUBLE,
  `position_value` DOUBLE,
  PRIMARY KEY (`portfolio_id`, `date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `hot_rank_snapshot` (
  `snap_ts` VARCHAR(64) NOT NULL,
  `source` VARCHAR(64) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `rank` BIGINT,
  `name` LONGTEXT,
  `rate` LONGTEXT,
  `pct` DOUBLE,
  `rank_chg` BIGINT,
  `hot_rank_chg` BIGINT,
  `price` DOUBLE,
  PRIMARY KEY (`snap_ts`, `source`, `code`),
  KEY `idx_hot_rank_code_ts` (`code`, `source`, `snap_ts`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `watchlist` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `code` VARCHAR(64) NOT NULL,
  `name` LONGTEXT,
  `kind` VARCHAR(191) DEFAULT 'stock',
  `sort_order` BIGINT DEFAULT 0,
  `alert_pct_up` DOUBLE,
  `alert_pct_down` DOUBLE,
  `alert_price` DOUBLE,
  `created_at` LONGTEXT,
  `updated_at` LONGTEXT,
  `alert_price_down` DOUBLE,
  `alert_ma` BIGINT,
  `alert_ma_dir` VARCHAR(191) DEFAULT 'both',
  `add_price` DOUBLE,
  PRIMARY KEY (`id`),
  CONSTRAINT `uq_watchlist_code` UNIQUE (`code`),
  KEY `idx_watchlist_sort` (`sort_order`, `id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `yesterday_zt_perf` (
  `date` VARCHAR(64) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `name` LONGTEXT,
  `price` DOUBLE,
  `zt_price` DOUBLE,
  `change_pct` DOUBLE,
  `amount` DOUBLE,
  `turnover_rate` DOUBLE,
  `amplitude` DOUBLE,
  `open_ratio` DOUBLE,
  `yesterday_cont` DOUBLE,
  `sector` LONGTEXT,
  `zt_days` BIGINT,
  `zt_count` BIGINT,
  PRIMARY KEY (`date`, `code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `sector_fund_flow_cls` (
  `date` VARCHAR(64) NOT NULL,
  `biz` VARCHAR(64) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `name` LONGTEXT,
  `index_price` DOUBLE,
  `pct` DOUBLE,
  `main_net` DOUBLE,
  `main_ratio` DOUBLE,
  `super_net` DOUBLE,
  `big_net` DOUBLE,
  `mid_net` DOUBLE,
  `small_net` DOUBLE,
  `net_5d` DOUBLE,
  `net_10d` DOUBLE,
  PRIMARY KEY (`date`, `biz`, `code`),
  KEY `idx_sector_biz_code_date_cls` (`biz`, `code`, `date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `strategy_pick_perf` (
  `signal_date` VARCHAR(64) NOT NULL,
  `strategy` VARCHAR(64) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `name` LONGTEXT,
  `mode` LONGTEXT,
  `score` DOUBLE,
  `tradeable` BIGINT,
  `cycle` LONGTEXT,
  `meta_json` LONGTEXT,
  `buy_date` LONGTEXT,
  `sell_date` LONGTEXT,
  `open_1` DOUBLE,
  `close_1` DOUBLE,
  `open_2` DOUBLE,
  `close_2` DOUBLE,
  `r_oo` DOUBLE,
  `r_oc` DOUBLE,
  `r_co` DOUBLE,
  `r_cc` DOUBLE,
  `status` LONGTEXT,
  `created_at` LONGTEXT,
  `updated_at` LONGTEXT,
  `n_oo` DOUBLE,
  `n_oc` DOUBLE,
  `n_co` DOUBLE,
  `n_cc` DOUBLE,
  `untradable` BIGINT,
  `pending_reason` LONGTEXT,
  PRIMARY KEY (`signal_date`, `strategy`, `code`),
  KEY `idx_pick_perf_signal_date` (`signal_date`),
  KEY `idx_pick_perf_code_date` (`code`, `signal_date`),
  KEY `idx_pick_perf_list` (`signal_date`, `strategy`, `score`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `pick_perf_snapshot` (
  `signal_date` VARCHAR(64) NOT NULL,
  `strategy` VARCHAR(64) NOT NULL,
  `cycle` LONGTEXT,
  `signal_count` BIGINT,
  `tradeable_count` BIGINT,
  `empty_reason` LONGTEXT,
  `env_json` LONGTEXT,
  `created_at` LONGTEXT,
  `updated_at` LONGTEXT,
  PRIMARY KEY (`signal_date`, `strategy`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `kline_year_stat` (
  `year` VARCHAR(8) NOT NULL,
  `dates` BIGINT,
  `codes` BIGINT,
  `rows` BIGINT,
  `refreshed_at` LONGTEXT,
  PRIMARY KEY (`year`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `kline_year_code_cnt` (
  `year` VARCHAR(8) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `cnt` BIGINT NOT NULL,
  PRIMARY KEY (`year`, `code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `ff_cyb_weight` (
  `weight_date` VARCHAR(16) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `name` LONGTEXT,
  `industry` LONGTEXT,
  `weight` DOUBLE,
  `rank` BIGINT,
  `updated_at` LONGTEXT,
  PRIMARY KEY (`weight_date`, `code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `ff_amount_top` (
  `date` VARCHAR(16) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `name` LONGTEXT,
  `rank` BIGINT,
  `price` DOUBLE,
  `pct` DOUBLE,
  `amount` DOUBLE,
  `total_mv` DOUBLE,
  `industry` LONGTEXT,
  `updated_at` LONGTEXT,
  PRIMARY KEY (`date`, `code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `stock_industry` (
  `code` VARCHAR(64) NOT NULL,
  `industry` LONGTEXT,
  `updated_at` LONGTEXT,
  PRIMARY KEY (`code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `nt_stock_basic` (
  `ts_code` VARCHAR(16) NOT NULL,
  `name` LONGTEXT,
  PRIMARY KEY (`ts_code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `nt_shareholders` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `ts_code` VARCHAR(16) NOT NULL,
  `ann_date` LONGTEXT,
  `end_date` VARCHAR(16) NOT NULL,
  `report_type` VARCHAR(32) DEFAULT 'TOP10',
  `holder_name` VARCHAR(128) NOT NULL,
  `hold_amount` DOUBLE,
  `hold_ratio` DOUBLE,
  `chg_amount` DOUBLE,
  `rank` BIGINT,
  PRIMARY KEY (`id`),
  CONSTRAINT `uq_nt_holder_date_rpt` UNIQUE (`ts_code`, `holder_name`, `end_date`, `report_type`),
  UNIQUE KEY `idx_nt_holder_unique` (`ts_code`, `holder_name`, `end_date`, `report_type`),
  KEY `idx_nt_holder_code` (`ts_code`),
  KEY `idx_nt_holder_end` (`end_date`),
  KEY `idx_nt_holder_rpt` (`report_type`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `nt_market_data` (
  `ts_code` VARCHAR(16) NOT NULL,
  `trade_date` VARCHAR(16) NOT NULL,
  `open` DOUBLE,
  `close` DOUBLE,
  `high` DOUBLE,
  `low` DOUBLE,
  `volume` DOUBLE,
  `amount` DOUBLE,
  CONSTRAINT `uq_nt_market_code_date` UNIQUE (`ts_code`, `trade_date`),
  KEY `idx_nt_mkt_code_date` (`ts_code`, `trade_date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `nt_stock_fundamentals` (
  `ts_code` VARCHAR(16) NOT NULL,
  `curr_price` DOUBLE,
  `total_mv` DOUBLE,
  `pe_ttm` DOUBLE,
  `pe_dyn` DOUBLE,
  `pb` DOUBLE,
  `roe` DOUBLE,
  `revenue_growth` DOUBLE,
  `net_profit_growth` DOUBLE,
  `gross_margin` DOUBLE,
  `net_margin` DOUBLE,
  `div_rate` DOUBLE,
  `update_date` LONGTEXT,
  PRIMARY KEY (`ts_code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `nt_positions_analysis` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `ts_code` VARCHAR(16) NOT NULL,
  `holder_name` VARCHAR(128) NOT NULL,
  `period_end` LONGTEXT NOT NULL,
  `hold_amount` DOUBLE,
  `est_cost` DOUBLE,
  `est_cost_opt` DOUBLE,
  `est_cost_con` DOUBLE,
  `cost_source` LONGTEXT,
  `confidence` VARCHAR(8),
  `curr_price` DOUBLE,
  `profit_rate` DOUBLE,
  `profit_rate_opt` DOUBLE,
  `profit_rate_con` DOUBLE,
  `status` LONGTEXT,
  `first_buy_date` LONGTEXT,
  `change_analysis` LONGTEXT,
  `is_latest` BIGINT DEFAULT 0,
  `update_time` LONGTEXT,
  PRIMARY KEY (`id`),
  KEY `idx_nt_pos_holder` (`holder_name`),
  KEY `idx_nt_pos_conf` (`confidence`),
  KEY `idx_nt_pos_latest` (`is_latest`),
  KEY `idx_nt_pos_code` (`ts_code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `nt_corporate_actions` (
  `ts_code` VARCHAR(16) NOT NULL,
  `ex_date` VARCHAR(16) NOT NULL,
  `bonus_ratio` DOUBLE,
  `transfer_ratio` DOUBLE,
  `cash_dividend` DOUBLE,
  `rights_ratio` DOUBLE,
  `rights_price` DOUBLE,
  `ann_date` LONGTEXT,
  CONSTRAINT `uq_ca_code_date` UNIQUE (`ts_code`, `ex_date`),
  KEY `idx_ca_code` (`ts_code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `nt_history_cost` (
  `ts_code` VARCHAR(16) NOT NULL,
  `holder_name` VARCHAR(128) NOT NULL,
  `hist_cost` DOUBLE,
  `total_invest` DOUBLE,
  `total_shares` DOUBLE,
  `first_buy_date` LONGTEXT,
  `calc_date` LONGTEXT,
  `basis_date` VARCHAR(16),
  CONSTRAINT `uq_nt_hist_cost_key` UNIQUE (`ts_code`, `holder_name`),
  KEY `idx_nt_hist_code` (`ts_code`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `bank_rsi_daily` (
  `ts_code` VARCHAR(16) NOT NULL,
  `trade_date` VARCHAR(16) NOT NULL,
  `close` DOUBLE,
  `open` DOUBLE,
  `rsi` DOUBLE,
  `price_change` DOUBLE,
  `rsi_change` DOUBLE,
  `trend_status` LONGTEXT,
  `name` LONGTEXT,
  CONSTRAINT `uq_rsi_code_date` UNIQUE (`ts_code`, `trade_date`),
  KEY `idx_rsi_code_date` (`ts_code`, `trade_date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `watchlist_group` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `name` LONGTEXT NOT NULL,
  `sort_order` BIGINT DEFAULT 0,
  `created_at` LONGTEXT,
  `updated_at` LONGTEXT,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `watchlist_group_item` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `group_id` BIGINT NOT NULL,
  `watchlist_id` BIGINT NOT NULL,
  `sort_order` BIGINT DEFAULT 0,
  `created_at` LONGTEXT,
  PRIMARY KEY (`id`),
  CONSTRAINT `uq_watchlist_group_item` UNIQUE (`group_id`, `watchlist_id`),
  KEY `idx_watchlist_group_item_watchlist` (`watchlist_id`),
  KEY `idx_watchlist_group_item_group` (`group_id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `users` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `username` VARCHAR(64) NOT NULL,
  `email` VARCHAR(128) NOT NULL,
  `password_hash` LONGTEXT NOT NULL,
  `role` VARCHAR(191) DEFAULT 'viewer',
  `status` VARCHAR(191) DEFAULT 'active',
  `display_name` LONGTEXT,
  `is_builtin` BIGINT DEFAULT 0,
  `last_login_at` LONGTEXT,
  `created_at` LONGTEXT,
  `updated_at` LONGTEXT,
  PRIMARY KEY (`id`),
  CONSTRAINT `uq_users_username` UNIQUE (`username`),
  CONSTRAINT `uq_users_email` UNIQUE (`email`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `auth_session` (
  `token_hash` VARCHAR(64) NOT NULL,
  `user_id` BIGINT NOT NULL,
  `expires_at` LONGTEXT NOT NULL,
  `created_at` LONGTEXT,
  PRIMARY KEY (`token_hash`),
  KEY `idx_auth_session_user` (`user_id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `call_auction_snapshot` (
  `date` VARCHAR(64) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `name` LONGTEXT,
  `price` DOUBLE,
  `pre_close` DOUBLE,
  `gap_pct` DOUBLE,
  `vol` DOUBLE,
  `amount` DOUBLE,
  `turnover` DOUBLE,
  `volume_ratio` DOUBLE,
  `captured_at` LONGTEXT,
  `float_mv` DOUBLE,
  `free_float_mv` DOUBLE,
  PRIMARY KEY (`date`, `code`),
  KEY `idx_call_auction_code_date` (`code`, `date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `cb_volume_pool` (
  `date` VARCHAR(64) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `name` LONGTEXT,
  `market` BIGINT,
  `stock_code` LONGTEXT,
  `stock_name` LONGTEXT,
  `stock_market` BIGINT,
  `price` DOUBLE,
  `pct` DOUBLE,
  `amount` DOUBLE,
  `volume` DOUBLE,
  `ratio` DOUBLE,
  PRIMARY KEY (`date`, `code`),
  KEY `idx_cb_volume_code_date` (`code`, `date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `cls_industry_board_snapshot` (
  `snap_ts` VARCHAR(64) NOT NULL,
  `code` VARCHAR(64) NOT NULL,
  `name` LONGTEXT,
  `pct` DOUBLE,
  `main_net` DOUBLE,
  `up_count` BIGINT,
  `down_count` BIGINT,
  `limit_up_num` BIGINT,
  `limit_down_num` BIGINT,
  `leader_code` LONGTEXT,
  `leader_name` LONGTEXT,
  `leader_pct` DOUBLE,
  PRIMARY KEY (`snap_ts`, `code`),
  KEY `idx_cls_industry_snap_ts` (`snap_ts`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `call_auction_daily_stat` (
  `date` VARCHAR(64) NOT NULL,
  `count` BIGINT,
  `avg_gap` DOUBLE,
  `gap_up` BIGINT,
  `gap_down` BIGINT,
  `total_amount` DOUBLE,
  `total_vol` DOUBLE,
  PRIMARY KEY (`date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

-- 与源索引对应的 PostgreSQL/SQLite 索引已在 CREATE TABLE 中内联（MySQL 索引名表内唯一）。

CREATE TABLE IF NOT EXISTS `call_auction_validation_cache` (
  `max_dates` BIGINT NOT NULL,
  `engine_version` BIGINT NOT NULL DEFAULT 1,
  `computed_at` VARCHAR(64) NOT NULL,
  `data_sig` VARCHAR(160),
  `payload` LONGTEXT NOT NULL,
  PRIMARY KEY (`max_dates`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `adj_factor` (
  `code` VARCHAR(64) NOT NULL,
  `date` VARCHAR(8) NOT NULL,
  `factor` DOUBLE NOT NULL,
  `source` VARCHAR(16),
  `updated_at` VARCHAR(32),
  PRIMARY KEY (`code`, `date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `wencai_favorite` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `user_id` BIGINT NOT NULL DEFAULT 0,
  `question` LONGTEXT NOT NULL,
  `query_type` VARCHAR(16) NOT NULL DEFAULT 'stock',
  `question_hash` VARCHAR(64) NOT NULL,
  `note` VARCHAR(200),
  `created_at` VARCHAR(64) NOT NULL,
  PRIMARY KEY (`id`),
  UNIQUE KEY `uq_wencai_favorite` (`user_id`, `question_hash`),
  KEY `idx_wencai_favorite_user` (`user_id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
CREATE TABLE IF NOT EXISTS `wencai_subscription` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `user_id` BIGINT NOT NULL DEFAULT 0,
  `name` VARCHAR(120) NOT NULL DEFAULT '',
  `question` LONGTEXT NOT NULL,
  `query_type` VARCHAR(16) NOT NULL DEFAULT 'stock',
  `question_hash` VARCHAR(64) NOT NULL,
  `enabled` BIGINT NOT NULL DEFAULT 1,
  `last_run_date` VARCHAR(16),
  `last_status` VARCHAR(24),
  `last_message` LONGTEXT,
  `last_row_count` BIGINT NOT NULL DEFAULT 0,
  `created_at` VARCHAR(64) NOT NULL,
  `updated_at` VARCHAR(64) NOT NULL,
  PRIMARY KEY (`id`),
  UNIQUE KEY `uq_wencai_subscription` (`user_id`, `question_hash`),
  KEY `idx_wencai_subscription_enabled` (`enabled`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
CREATE TABLE IF NOT EXISTS `wencai_subscription_run` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `subscription_id` BIGINT NOT NULL,
  `trade_date` VARCHAR(16) NOT NULL,
  `question` LONGTEXT NOT NULL,
  `query_type` VARCHAR(16) NOT NULL DEFAULT 'stock',
  `status` VARCHAR(24) NOT NULL,
  `row_count` BIGINT NOT NULL DEFAULT 0,
  `picked_count` BIGINT NOT NULL DEFAULT 0,
  `attempts` BIGINT NOT NULL DEFAULT 0,
  `message` LONGTEXT,
  `started_at` VARCHAR(64),
  `finished_at` VARCHAR(64),
  PRIMARY KEY (`id`),
  UNIQUE KEY `uq_wencai_subscription_run` (`subscription_id`, `trade_date`),
  KEY `idx_wencai_subscription_run_date` (`trade_date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
CREATE TABLE IF NOT EXISTS `wencai_subscription_pick` (
  `id` BIGINT NOT NULL AUTO_INCREMENT,
  `run_id` BIGINT NOT NULL,
  `subscription_id` BIGINT NOT NULL,
  `trade_date` VARCHAR(16) NOT NULL,
  `code` VARCHAR(16) NOT NULL,
  `name` VARCHAR(120) NOT NULL DEFAULT '',
  `pick_price` DOUBLE,
  `change_pct` DOUBLE,
  `extra_json` LONGTEXT,
  `created_at` VARCHAR(64) NOT NULL,
  PRIMARY KEY (`id`),
  UNIQUE KEY `uq_wencai_subscription_pick` (`run_id`, `code`),
  KEY `idx_wencai_subscription_pick_sub` (`subscription_id`, `trade_date`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
