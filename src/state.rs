//! 应用共享状态。
use std::sync::Arc;
use std::time::Instant;

use sqlx::AnyPool;

use crate::cache::AppCache;
use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::security;
use crate::tasks::TaskManager;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: AnyPool,
    pub cache: AppCache,
    pub tasks: TaskManager,
    pub http: reqwest::Client,
    /// 同花顺 Fuyao 公开数据源客户端（未配置 HITHINK_FINANCE_API_KEY 时为 None）
    pub ths: Option<hithink_finance_rs::AsyncClient>,
    pub legacy_token: String,
    pub login_guard: crate::login_guard::LoginGuard,
    pub started_at: Instant,
}

impl AppState {
    pub async fn new(config: Config) -> AppResult<Self> {
        let cfg = Arc::new(config);
        let db = crate::db::init_db(&cfg).await.map_err(|e| match e {
            AppError::Db(e) => AppError::Other(format!("数据库初始化失败: {e}")),
            other => other,
        })?;
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(cfg.fetch_timeout.max(1)))
            .connect_timeout(std::time::Duration::from_secs(8))
            .pool_max_idle_per_host(16)
            .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36")
            .build()
            .map_err(|e| AppError::Other(format!("HTTP 客户端初始化失败: {e}")))?;
        // 对齐源 `security.py`：旧版稳定令牌默认不启用；仅显式开启且非默认管理员密码时启用。
        let legacy_token = if cfg.allow_legacy_token {
            if cfg.admin_password.is_empty() || cfg.admin_password == "admin123" {
                tracing::warn!("旧版稳定令牌未启用：请先修改默认管理员密码");
                String::new()
            } else {
                security::legacy_token(&cfg.admin_email, &cfg.admin_password)
            }
        } else {
            String::new()
        };
        let login_guard = crate::login_guard::LoginGuard::new(
            cfg.login_max_fails,
            cfg.login_ip_max_fails,
            cfg.login_window_sec,
        );
        crate::modules::wencai::upstream::init_settings(
            crate::modules::wencai::upstream::WencaiSettings {
                cookie: cfg.wencai_cookie.clone(),
                proxy_url: cfg.wencai_proxy_url.clone(),
                timeout_sec: cfg.wencai_timeout_sec,
                min_interval_ms: cfg.wencai_min_interval_ms,
                max_retries: cfg.wencai_max_retries,
            },
        );
        let tasks = TaskManager::from_config(&cfg);
        let ths = match crate::thsdsource::build_client(&crate::thsdsource::ThsSettings {
            api_key: cfg.hithink_api_key.clone(),
            base_url: cfg.hithink_base_url.clone(),
            timeout_sec: cfg.fetch_timeout.max(15),
        }) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("{e}");
                None
            }
        };
        let state = Self {
            config: cfg,
            db,
            cache: AppCache::new(),
            tasks,
            http,
            ths,
            legacy_token,
            login_guard,
            started_at: Instant::now(),
        };
        Ok(state)
    }

    /// 启动时用户体系初始化（幂等）
    pub async fn bootstrap_security(&self) {
        if let Err(e) = security::init_super_admin(self).await {
            tracing::error!("用户体系初始化失败：{}", e.message());
        }
        if let Err(e) = security::purge_expired_sessions(self).await {
            tracing::warn!("清理过期会话失败：{}", e.message());
        }
    }
}
