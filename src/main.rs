//! 日盈一个点 · 后端入口（Rust / axum）。
use std::net::SocketAddr;

use oneday_rs::app::build_app;
use oneday_rs::config::{redacted_summary, Config};
use oneday_rs::state::AppState;

fn verify_tz() {
    let naive = chrono::Local::now();
    let cn = oneday_rs::time::now_cn();
    let skew_h = (naive.timestamp() as f64 - cn.timestamp() as f64).abs() / 3600.0;
    let tz = std::env::var("TZ").unwrap_or_default();
    if skew_h > 0.5 {
        tracing::error!(
            "容器时区异常：naive now() 与东八区差 {:.1} 小时（naive={}，TZ={:?}）——依赖 naive 时间的展示时间戳会全部偏移，别忽略这条日志",
            skew_h,
            naive.format("%Y-%m-%d %H:%M:%S"),
            tz
        );
    } else {
        tracing::info!(
            "容器时区校验通过：naive now() 与东八区一致（{}，TZ={:?}）",
            naive.format("%Y-%m-%d %H:%M:%S"),
            tz
        );
    }
}

#[tokio::main]
async fn main() {
    let argv: Vec<String> = std::env::args().collect();
    if argv.len() > 1 {
        let code = match argv[1].as_str() {
            "migrate-db" => oneday_rs::db_migrate::run_cli(&argv[2..]).await,
            "migrate-kline-to-raw" => run_migrate_kline_to_raw(&argv[2..]).await,
            "migrate-nt-kline-to-raw" => run_migrate_nt_kline_to_raw(&argv[2..]).await,
            "-h" | "--help" | "help" => {
                print_cli_help();
                0
            }
            other => {
                eprintln!("未知子命令: {other}");
                print_cli_help();
                2
            }
        };
        std::process::exit(code);
    }

    let config = Config::load();
    oneday_rs::logging::init(&config);
    verify_tz();
    if config.uses_default_admin_password() {
        tracing::warn!(
            "安全警告：检测到管理员仍使用默认密码，生产环境请立即通过 ADMIN_PASSWORD 环境变量或 config.toml [admin].password 覆盖默认密码"
        );
    }
    tracing::info!("启动配置: {}", redacted_summary(&config));

    let state = match AppState::new(config).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("初始化失败: {e}");
            std::process::exit(1);
        }
    };
    state.bootstrap_security().await;
    // 备份临时目录：启动即回收（残留任务状态只存在于内存）。
    oneday_rs::modules::data_admin::purge_backup_dir();

    // 启动即清一次废票（不看当日 daily meta，失败不阻断启动）
    match oneday_rs::modules::track::repository::purge_track_dead(
        &state,
        oneday_rs::modules::track::MAX_TRACK_DAYS,
        false,
    )
    .await
    {
        Ok(p) => {
            if p["deleted"].as_i64().unwrap_or(0) > 0 {
                tracing::info!("启动清理：硬删除废票 {} 只", p["deleted"]);
            }
        }
        Err(e) => tracing::warn!("启动清理失败（不影响启动，日更 15:25 会再清一次）：{e}"),
    }

    oneday_rs::modules::nationaltm::init_nt_kline_mode(&state).await;
    // 启动检测/清理国家队 mock 样品数据（MOCK_MODE=false 时）
    if let Some(p) = oneday_rs::modules::nationaltm::mock::cleanup_mock_if_needed(&state).await {
        tracing::info!("启动清理：已移除国家投资 mock 样品数据 {}", p["deleted"]);
    }
    oneday_rs::modules::data_admin::price_migrate::ensure_and_start(&state).await;

    // 后台调度与代理池预热；SCHEDULER_ENABLED=false 可关闭（测试/基准/只读巡检）
    let scheduler_enabled = std::env::var("SCHEDULER_ENABLED")
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
        })
        .unwrap_or(true);
    if scheduler_enabled {
        // 调度器（后续模块化注册）
        oneday_rs::scheduler::start_all(state.clone());

        // 启动后预热数据健康检查与日线计数缓存，避免首次 /api/data/health 冷启动扫描。
        {
            let st = state.clone();
            tokio::spawn(async move {
                let _ = oneday_rs::modules::data_admin::health::data_health(&st).await;
            });
        }

        // 代理池：Redis 有数据直接用，否则在线刷新（不阻塞启动）
        let st = state.clone();
        tokio::spawn(async move {
            let n = oneday_rs::proxy_pool::try_load(&st.http, &st.cache).await;
            tracing::info!("proxy_pool: 启动加载完成，可用节点 {n} 个");
        });
    } else {
        tracing::info!("SCHEDULER_ENABLED=false：已跳过后台调度器与代理池预热");
    }

    let bind = state.config.bind.clone();
    let shutdown_state = state.clone();
    let app = build_app(state);
    let addr: SocketAddr = match bind.parse() {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("监听地址非法 {bind}: {e}");
            std::process::exit(1);
        }
    };
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("监听 {addr} 失败: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!("oneday-rs 已启动: http://{addr}（OpenAPI: /api/docs）");

    let shutdown = async move {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        #[cfg(unix)]
        let terminate = async {
            if let Ok(mut sig) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                sig.recv().await;
            }
        };
        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();
        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
        tracing::info!("收到退出信号，正在优雅关闭…");
        let drained = shutdown_state.tasks.shutdown(None).await;
        tracing::info!("任务池关闭完成（drained={drained}）");
    };

    if let Err(e) = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
    {
        tracing::error!("服务异常退出: {e}");
    }
}

fn print_cli_help() {
    println!("用法:");
    println!("  oneday-rs                       启动 HTTP 服务");
    println!("  oneday-rs migrate-db --from URL --to URL [--batch 500] [--no-migrate] [--no-verify] [--tables t1,t2]");
    println!("  oneday-rs migrate-kline-to-raw [--codes a,b] [--limit N] [--drop-failed] [--dry-run] [--log-every 20]");
    println!(
        "  oneday-rs migrate-nt-kline-to-raw [--codes a,b] [--limit N] [--dry-run] [--no-analyze]"
    );
    println!("（对应 Python scripts/migrate_db.py、scripts/migrate_kline_to_raw.py、scripts/migrate_nt_kline_to_raw.py）");
}

/// 解析 `--flag value`、布尔 `--flag`；未知参数返回错误（退出码 2，同 argparse）。
fn parse_flag_value(args: &[String], i: &mut usize, name: &str) -> Result<String, i32> {
    *i += 1;
    match args.get(*i) {
        Some(v) => Ok(v.clone()),
        None => {
            eprintln!("参数 {name} 需要一个值");
            Err(2)
        }
    }
}

async fn run_migrate_kline_to_raw(args: &[String]) -> i32 {
    let mut codes = String::new();
    let mut limit: Option<i64> = None;
    let mut drop_failed = false;
    let mut dry_run = false;
    let mut log_every: i64 = 20;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--codes" => match parse_flag_value(args, &mut i, "--codes") {
                Ok(v) => codes = v,
                Err(c) => return c,
            },
            "--limit" => match parse_flag_value(args, &mut i, "--limit") {
                Ok(v) => match v.parse() {
                    Ok(n) => limit = Some(n),
                    Err(_) => {
                        eprintln!("参数 --limit 需要整数");
                        return 2;
                    }
                },
                Err(c) => return c,
            },
            "--log-every" => match parse_flag_value(args, &mut i, "--log-every") {
                Ok(v) => match v.parse() {
                    Ok(n) => log_every = n,
                    Err(_) => {
                        eprintln!("参数 --log-every 需要整数");
                        return 2;
                    }
                },
                Err(c) => return c,
            },
            "--drop-failed" => drop_failed = true,
            "--dry-run" => dry_run = true,
            "-h" | "--help" => {
                println!("用法: oneday-rs migrate-kline-to-raw [--codes a,b] [--limit N] [--drop-failed] [--dry-run] [--log-every 20]");
                return 0;
            }
            other => {
                eprintln!("未知参数: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let code_list: Vec<String> = codes
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let config = Config::load();
    oneday_rs::logging::init(&config);
    let state = match AppState::new(config).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("初始化失败: {}", e.message());
            return 1;
        }
    };
    let opts = oneday_rs::modules::data_admin::price_migrate::DailyMigrateOptions {
        codes: if code_list.is_empty() {
            None
        } else {
            Some(code_list)
        },
        limit,
        drop_failed,
        dry_run,
        log_every,
        workers: 1,
        drop_failed_after: None,
    };
    let res = oneday_rs::modules::data_admin::price_migrate::migrate_daily(&state, &opts).await;
    println!(
        "{}",
        serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string())
    );
    let status = res["status"].as_str().unwrap_or("");
    if matches!(status, "already_raw" | "dry_run" | "migrated") {
        0
    } else {
        1
    }
}

async fn run_migrate_nt_kline_to_raw(args: &[String]) -> i32 {
    let mut codes = String::new();
    let mut limit: Option<i64> = None;
    let mut dry_run = false;
    let mut no_analyze = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--codes" => match parse_flag_value(args, &mut i, "--codes") {
                Ok(v) => codes = v,
                Err(c) => return c,
            },
            "--limit" => match parse_flag_value(args, &mut i, "--limit") {
                Ok(v) => match v.parse() {
                    Ok(n) => limit = Some(n),
                    Err(_) => {
                        eprintln!("参数 --limit 需要整数");
                        return 2;
                    }
                },
                Err(c) => return c,
            },
            "--dry-run" => dry_run = true,
            "--no-analyze" => no_analyze = true,
            "-h" | "--help" => {
                println!("用法: oneday-rs migrate-nt-kline-to-raw [--codes a,b] [--limit N] [--dry-run] [--no-analyze]");
                return 0;
            }
            other => {
                eprintln!("未知参数: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let code_list: Vec<String> = codes
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let codes_opt = if code_list.is_empty() {
        None
    } else {
        Some(code_list)
    };
    let config = Config::load();
    oneday_rs::logging::init(&config);
    let state = match AppState::new(config).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("初始化失败: {}", e.message());
            return 1;
        }
    };
    if dry_run {
        let total_rows =
            oneday_rs::db::count(&state.db, "SELECT COUNT(*) FROM nt_market_data", &[])
                .await
                .unwrap_or(0);
        let code_cnt = oneday_rs::db::count(
            &state.db,
            "SELECT COUNT(DISTINCT ts_code) FROM nt_market_data",
            &[],
        )
        .await
        .unwrap_or(0);
        let mode = oneday_rs::modules::nationaltm::nt_kline_mode(&state).await;
        let res = serde_json::json!({
            "status": "dry_run",
            "mode": mode,
            "target_codes": codes_opt.as_ref().map(|v| v.len()).unwrap_or(0),
            "market_rows": total_rows,
            "market_codes": code_cnt,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string())
        );
        return 0;
    }
    let mut effective_codes = codes_opt;
    if let Some(lim) = limit {
        if effective_codes.is_none() {
            let n = lim.max(0);
            let sql = if n > 0 {
                "SELECT DISTINCT ts_code FROM nt_market_data ORDER BY ts_code LIMIT ?"
            } else {
                "SELECT DISTINCT ts_code FROM nt_market_data WHERE 1 = 0"
            };
            let binds: Vec<oneday_rs::db::DbVal> = if n > 0 {
                vec![oneday_rs::db::DbVal::int(n)]
            } else {
                vec![]
            };
            let rows = oneday_rs::db::fetch_all(&state.db, sql, &binds)
                .await
                .unwrap_or_default();
            let list: Vec<String> = rows
                .into_iter()
                .filter_map(|r| {
                    r.get("ts_code")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .collect();
            effective_codes = Some(list);
        }
    }
    let opts = oneday_rs::modules::data_admin::price_migrate::NtMigrateOptions {
        codes: effective_codes,
        workers: 2,
        drop_failed_after: None,
        ..Default::default()
    };
    let mut res = oneday_rs::modules::data_admin::price_migrate::migrate_nt(&state, &opts).await;
    let status = res["status"].as_str().unwrap_or("").to_string();
    if matches!(status.as_str(), "migrated" | "already_raw") && !no_analyze {
        match oneday_rs::modules::nationaltm::engine::run_analysis(&state).await {
            Ok(v) => {
                if let Some(m) = res.as_object_mut() {
                    m.insert("analysis".into(), v);
                }
            }
            Err(e) => {
                eprintln!("分析引擎重算失败: {}", e.message());
            }
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string())
    );
    if matches!(status.as_str(), "migrated" | "already_raw") {
        0
    } else {
        1
    }
}
