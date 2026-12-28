//! 日盈一个点 · 后端入口（Rust / axum）。
use std::net::SocketAddr;

use oneday_rs::app::build_app;
use oneday_rs::config::{redacted_summary, Config};
use oneday_rs::state::AppState;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                tracing_subscriber::EnvFilter::new("info,tower_http=warn,sqlx=warn")
            }),
        )
        .with_target(true)
        .init();

    let config = Config::load();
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

    oneday_rs::modules::nationaltm::init_nt_kline_mode(&state).await;
    oneday_rs::modules::data_admin::price_migrate::ensure_and_start(&state);
    // 启动检测/清理国家队 mock 样品数据（MOCK_MODE=false 时）
    if let Some(p) = oneday_rs::modules::nationaltm::mock::cleanup_mock_if_needed(&state).await {
        tracing::info!("启动清理：已移除国家投资 mock 样品数据 {}", p["deleted"]);
    }

    // 调度器（后续模块化注册）
    oneday_rs::scheduler::start_all(state.clone());

    // 代理池：Redis 有数据直接用，否则在线刷新（不阻塞启动）
    {
        let st = state.clone();
        tokio::spawn(async move {
            let n = oneday_rs::proxy_pool::try_load(&st.http, &st.cache).await;
            tracing::info!("proxy_pool: 启动加载完成，可用节点 {n} 个");
        });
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
