//! 全局配置：读取 config.toml + 环境变量覆盖（口径与原 Python `app/config.py` 一致）。
//!
//! 优先级：环境变量 > config.toml > 默认值。相对路径基于 config.toml 所在目录解析。
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::tdx::TdxConfig;

#[derive(Debug, Clone)]
pub struct Config {
    pub base_dir: PathBuf,
    pub config_path: PathBuf,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub cache_dir: PathBuf,
    pub database_url: String,

    pub default_rolling_days: i64,
    pub hot_rank_keep_days: i64,

    pub fetch_retry_max: i64,
    pub fetch_retry: i64,
    pub fetch_timeout: u64,
    /// 通达信日K备用源配置（rustdx-complete）
    pub tdx: TdxConfig,

    pub ff_fetch_budget: f64,
    pub ff_breaker_fails: i64,
    pub ff_breaker_cooldown: f64,

    pub admin_email: String,
    pub admin_password: String,

    /// 旧版稳定令牌（默认关闭；仅显式开启且非默认管理员密码时启用）
    pub allow_legacy_token: bool,
    /// 允许的跨域来源（默认空 = 不启用 CORS）
    pub cors_allow_origins: Vec<String>,
    /// 登录失败限流：同 (IP, 账号) 最大失败次数
    pub login_max_fails: i64,
    /// 登录失败限流：同 IP 最大失败次数
    pub login_ip_max_fails: i64,
    /// 登录失败限流窗口（秒）
    pub login_window_sec: i64,

    pub ths_session_dir: String,
    pub ths_username: String,
    pub ths_password: String,
    pub ths_limit_codes: String,
    /// 同花顺开放数据 Fuyao（Hithink Financial API）API Key；空 = 不启用
    pub hithink_api_key: String,
    /// Fuyao API base URL（默认官方地址；测试/网关可覆盖）
    pub hithink_base_url: String,

    /// 每日报告 Markdown 目录（默认 `<base>/stock-report`，环境变量 `STOCK_REPORT_DIR` 覆盖）
    pub report_dir: PathBuf,
    /// 前端构建产物目录（默认 `<base>/web/vite-app/dist`，环境变量 `WEB_DIST` 覆盖）
    pub web_dist: PathBuf,
    /// 运行时是否启用内嵌前端（默认 true；false = 纯 API 模式，仅关闭静态资源/SPA fallback）
    pub serve_web: bool,
    /// 监听地址：环境变量 `FFS_BIND`（默认 127.0.0.1:8080）
    pub bind: String,
    /// GitHub API Token（每日报告回落到 GitHub 时使用）
    pub github_token: String,
    /// GitHub 报告仓库（owner/repo），环境变量 `STOCK_REPORT_REPO`
    pub github_repo: String,
    /// 是否 Mock 国家队数据（NATIONALTM_MOCK=true）
    pub nationaltm_mock: bool,

    pub tasks_workers: usize,
    pub tasks_queue_size: usize,
    pub tasks_task_timeout_sec: f64,
    pub tasks_shutdown_grace_sec: f64,
    pub tasks_result_ttl_sec: f64,
    pub tasks_max_retained: usize,

    pub wencai_cookie: String,
    pub wencai_proxy_url: String,
    pub wencai_timeout_sec: u64,
    pub wencai_min_interval_ms: i64,
    pub wencai_max_retries: i64,

    /// 是否输出日志到控制台（stdout）
    pub log_console: bool,
    /// 是否输出日志到文件（按大小轮转）
    pub log_file: bool,
    /// 日志目录（相对 data_dir 解析）
    pub log_dir: PathBuf,
    /// 单个日志文件最大字节数（默认 2 MiB）
    pub log_max_file_bytes: u64,
    /// 日志文件总数上限（含当前写入文件；默认 3 = 1 活跃 + 2 归档）
    pub log_max_files: usize,

    raw: toml::Value,
}

impl Config {
    pub fn load() -> Self {
        let base_dir = env::var("FFS_BASE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| default_base_dir());
        let config_path = env::var("FFS_CONFIG")
            .map(PathBuf::from)
            .map(|p| if p.is_absolute() { p } else { base_dir.join(p) })
            .unwrap_or_else(|_| base_dir.join("config.toml"));

        let raw = fs::read_to_string(&config_path)
            .ok()
            .and_then(|s| toml::from_str::<toml::Value>(&s).ok())
            .unwrap_or(toml::Value::Table(Default::default()));

        let cfg_dir = config_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| base_dir.clone());

        let data_raw = env_str("STOCK_DATA_DIR").unwrap_or_else(|| {
            Self::get_str(&raw, "data", "dir").unwrap_or_else(|| "data".to_string())
        });
        let data_dir = resolve_path(&cfg_dir, &data_raw);
        let _ = fs::create_dir_all(&data_dir);
        let cache_dir = data_dir.join("cache");
        let _ = fs::create_dir_all(&cache_dir);
        let db_path = data_dir.join("stock.db");

        let database_url = env_str("STOCK_DATABASE_URL")
            .or_else(|| Self::get_str(&raw, "database", "url"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("sqlite:///{}", db_path.display()));

        let default_rolling_days = Self::get_i64(&raw, "review", "rolling_days").unwrap_or(120);
        let hot_rank_keep_days = env::var("STOCK_HOT_RANK_KEEP_DAYS")
            .ok()
            .and_then(|s| s.parse().ok())
            .or_else(|| Self::get_i64(&raw, "hot_rank", "keep_days"))
            .unwrap_or(90);

        let fetch_retry_max = 3i64;
        let fetch_retry = env::var("STOCK_FETCH_RETRY")
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| Self::get_i64(&raw, "network", "fetch_retry"))
            .unwrap_or(2)
            .clamp(1, fetch_retry_max);
        let fetch_timeout = Self::get_i64(&raw, "network", "fetch_timeout")
            .unwrap_or(20)
            .max(1) as u64;

        let ff_fetch_budget = env::var("STOCK_FF_BUDGET")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| Self::get_f64(&raw, "network", "ff_budget"))
            .unwrap_or(25.0);
        let ff_breaker_fails = env::var("STOCK_FF_BREAKER_FAILS")
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| Self::get_i64(&raw, "network", "ff_breaker_fails"))
            .unwrap_or(3);
        let ff_breaker_cooldown = env::var("STOCK_FF_BREAKER_COOLDOWN")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| Self::get_f64(&raw, "network", "ff_breaker_cooldown"))
            .unwrap_or(300.0);

        let admin_email = env_str("ADMIN_EMAIL")
            .or_else(|| Self::get_str(&raw, "admin", "email"))
            .unwrap_or_else(|| "admin@example.com".to_string());
        let admin_password = env_str("ADMIN_PASSWORD")
            .or_else(|| Self::get_str(&raw, "admin", "password"))
            .unwrap_or_else(|| "admin123".to_string());

        // 对齐源 `config.py`：旧版稳定令牌默认关闭；CORS 默认不启用；登录失败限流参数。
        let allow_legacy_token = env_str("AUTH_ALLOW_LEGACY_TOKEN")
            .or_else(|| Self::get_str(&raw, "auth", "allow_legacy_token"))
            .map(|s| {
                matches!(
                    s.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false);
        let cors_raw = env_str("CORS_ALLOW_ORIGINS")
            .or_else(|| Self::cors_origins_raw(&raw))
            .unwrap_or_default();
        let cors_allow_origins: Vec<String> = cors_raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let login_max_fails = env::var("LOGIN_MAX_FAILS")
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| Self::get_i64(&raw, "auth", "login_max_fails"))
            .unwrap_or(5);
        let login_ip_max_fails = env::var("LOGIN_IP_MAX_FAILS")
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| Self::get_i64(&raw, "auth", "login_ip_max_fails"))
            .unwrap_or(20);
        let login_window_sec = env::var("LOGIN_WINDOW_SEC")
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| Self::get_i64(&raw, "auth", "login_window_sec"))
            .unwrap_or(900);

        let ths_session_dir = env_str("THS_SESSION_DIR")
            .or_else(|| Self::get_str(&raw, "ths", "session_dir"))
            .unwrap_or_default();
        let ths_username = env_str("THS_USERNAME")
            .or_else(|| Self::get_str(&raw, "ths", "username"))
            .unwrap_or_default();
        let ths_password = env_str("THS_PASSWORD")
            .or_else(|| Self::get_str(&raw, "ths", "password"))
            .unwrap_or_default();
        let ths_limit_codes = env_str("THS_LIMIT_CODES")
            .or_else(|| Self::get_str(&raw, "ths", "limit_codes"))
            .unwrap_or_default();
        let hithink_api_key = env_str("HITHINK_FINANCE_API_KEY")
            .or_else(|| env_str("FUYAO_API_KEY"))
            .or_else(|| Self::get_str(&raw, "ths", "api_key"))
            .or_else(|| Self::get_str(&raw, "ths", "hithink_api_key"))
            .unwrap_or_default();
        let hithink_base_url = env_str("HITHINK_FINANCE_BASE_URL")
            .or_else(|| Self::get_str(&raw, "ths", "base_url"))
            .or_else(|| Self::get_str(&raw, "ths", "hithink_base_url"))
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| hithink_finance_rs::DEFAULT_BASE_URL.to_string());

        let report_dir = env_str("STOCK_REPORT_DIR")
            .map(|p| resolve_path(&base_dir, &p))
            .unwrap_or_else(|| base_dir.join("stock-report"));
        let web_dist = env_str("WEB_DIST")
            .map(|p| resolve_path(&base_dir, &p))
            .unwrap_or_else(|| base_dir.join("web/vite-app/dist"));
        let serve_web = env_str("WEB_ENABLED")
            .or_else(|| env_str("SERVE_WEB"))
            .or_else(|| Self::get_str(&raw, "web", "enabled"))
            .map(|v| parse_bool_setting(&v))
            .unwrap_or(true);
        let bind = env::var("FFS_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_string());
        let github_token = env::var("GITHUB_TOKEN").unwrap_or_default();
        let github_repo = env::var("STOCK_REPORT_REPO")
            .unwrap_or_else(|_| "fireinrain/fight-for-stock".to_string());
        let nationaltm_mock = env::var("NATIONALTM_MOCK")
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);

        let env_i64_or = |env_key: &str, section: &str, key: &str, default: i64| -> i64 {
            env::var(env_key)
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
                .or_else(|| Self::get_i64(&raw, section, key))
                .unwrap_or(default)
        };
        let tdx_enabled = env_str("TDX_ENABLED")
            .or_else(|| Self::get_str(&raw, "tdx", "enabled"))
            .map(|v| parse_bool_setting(&v))
            .unwrap_or(true);
        let tdx = TdxConfig {
            enabled: tdx_enabled,
            timeout_sec: env_i64_or("TDX_TIMEOUT_SEC", "tdx", "timeout_sec", 5).clamp(1, 60) as u64,
            auto_reconnect: env_i64_or("TDX_AUTO_RECONNECT", "tdx", "auto_reconnect", 2)
                .clamp(0, 10) as usize,
            retry_delay_ms: env_i64_or("TDX_RETRY_DELAY_MS", "tdx", "retry_delay_ms", 0)
                .clamp(0, 5000) as u64,
        };
        let tasks_workers = env_i64_or("TASKS_WORKERS", "tasks", "workers", 4).max(1) as usize;
        let tasks_queue_size =
            env_i64_or("TASKS_QUEUE_SIZE", "tasks", "queue_size", 64).max(1) as usize;
        let tasks_task_timeout_sec =
            env_i64_or("TASKS_TIMEOUT_SEC", "tasks", "task_timeout_sec", 7200).max(1) as f64;
        let tasks_shutdown_grace_sec =
            env_i64_or("TASKS_SHUTDOWN_GRACE_SEC", "tasks", "shutdown_grace_sec", 5).max(0) as f64;
        let tasks_result_ttl_sec =
            env_i64_or("TASKS_RESULT_TTL_SEC", "tasks", "result_ttl_sec", 7200).max(1) as f64;
        let tasks_max_retained =
            env_i64_or("TASKS_MAX_RETAINED", "tasks", "max_retained_tasks", 1000).max(1) as usize;
        let wencai_cookie = env_str("WENCAI_COOKIE")
            .or_else(|| Self::get_str(&raw, "wencai", "cookie"))
            .unwrap_or_default();
        let wencai_proxy_url = env_str("WENCAI_PROXY_URL")
            .or_else(|| Self::get_str(&raw, "wencai", "proxy_url"))
            .unwrap_or_default();
        let wencai_timeout_sec =
            env_i64_or("WENCAI_TIMEOUT_SEC", "wencai", "timeout_sec", 25).max(1) as u64;
        let wencai_min_interval_ms =
            env_i64_or("WENCAI_MIN_INTERVAL_MS", "wencai", "min_interval_ms", 500).max(0);
        let wencai_max_retries =
            env_i64_or("WENCAI_MAX_RETRIES", "wencai", "max_retries", 1).max(0);

        let log_console = env_str("LOG_CONSOLE")
            .or_else(|| Self::get_str(&raw, "logging", "console"))
            .map(|v| parse_bool_setting(&v))
            .unwrap_or(true);
        let log_file = env_str("LOG_FILE")
            .or_else(|| Self::get_str(&raw, "logging", "file"))
            .map(|v| parse_bool_setting(&v))
            .unwrap_or(true);
        let log_dir_raw = env_str("LOG_DIR")
            .or_else(|| Self::get_str(&raw, "logging", "dir"))
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "logs".to_string());
        let log_dir = resolve_path(&data_dir, &log_dir_raw);
        let log_max_file_bytes = env_i64_or(
            "LOG_MAX_FILE_BYTES",
            "logging",
            "max_file_bytes",
            2 * 1024 * 1024,
        )
        .clamp(1024, 1024 * 1024 * 1024) as u64;
        let log_max_files =
            env_i64_or("LOG_MAX_FILES", "logging", "max_files", 3).clamp(2, 50) as usize;

        Self {
            base_dir,
            config_path,
            data_dir,
            db_path,
            cache_dir,
            database_url,
            default_rolling_days,
            hot_rank_keep_days,
            fetch_retry_max,
            fetch_retry,
            fetch_timeout,
            tdx,
            ff_fetch_budget,
            ff_breaker_fails,
            ff_breaker_cooldown,
            admin_email,
            admin_password,
            allow_legacy_token,
            cors_allow_origins,
            login_max_fails,
            login_ip_max_fails,
            login_window_sec,
            ths_session_dir,
            ths_username,
            ths_password,
            ths_limit_codes,
            hithink_api_key,
            hithink_base_url,
            report_dir,
            web_dist,
            serve_web,
            bind,
            github_token,
            github_repo,
            nationaltm_mock,
            tasks_workers,
            tasks_queue_size,
            tasks_task_timeout_sec,
            tasks_shutdown_grace_sec,
            tasks_result_ttl_sec,
            tasks_max_retained,
            wencai_cookie,
            wencai_proxy_url,
            wencai_timeout_sec,
            wencai_min_interval_ms,
            wencai_max_retries,
            log_console,
            log_file,
            log_dir,
            log_max_file_bytes,
            log_max_files,
            raw,
        }
    }

    /// 是否仍使用默认管理员密码（仅用于启动告警，不参与鉴权逻辑）。
    pub fn uses_default_admin_password(&self) -> bool {
        self.admin_password == "admin123"
    }

    #[cfg(test)]
    pub fn for_test(data_dir: &Path, database_url: String) -> Self {
        let _ = fs::create_dir_all(data_dir);
        let cache_dir = data_dir.join("cache");
        let _ = fs::create_dir_all(&cache_dir);
        Self {
            base_dir: data_dir.to_path_buf(),
            config_path: data_dir.join("config.toml"),
            data_dir: data_dir.to_path_buf(),
            db_path: data_dir.join("stock.db"),
            cache_dir,
            database_url,
            default_rolling_days: 30,
            hot_rank_keep_days: 30,
            fetch_retry_max: 2,
            fetch_retry: 1,
            fetch_timeout: 5,
            tdx: TdxConfig {
                enabled: false,
                ..Default::default()
            },
            ff_fetch_budget: 30.0,
            ff_breaker_fails: 3,
            ff_breaker_cooldown: 60.0,
            admin_email: "admin@example.com".into(),
            admin_password: "admin123".into(),
            allow_legacy_token: false,
            cors_allow_origins: Vec::new(),
            login_max_fails: 5,
            login_ip_max_fails: 20,
            login_window_sec: 900,
            ths_session_dir: String::new(),
            ths_username: String::new(),
            ths_password: String::new(),
            ths_limit_codes: String::new(),
            hithink_api_key: String::new(),
            hithink_base_url: hithink_finance_rs::DEFAULT_BASE_URL.to_string(),
            report_dir: data_dir.join("stock-report"),
            web_dist: data_dir.join("web"),
            serve_web: true,
            bind: "127.0.0.1:0".into(),
            github_token: String::new(),
            github_repo: String::new(),
            nationaltm_mock: false,
            tasks_workers: 4,
            tasks_queue_size: 64,
            tasks_task_timeout_sec: 7200.0,
            tasks_shutdown_grace_sec: 5.0,
            tasks_result_ttl_sec: 7200.0,
            tasks_max_retained: 1000,
            wencai_cookie: String::new(),
            wencai_proxy_url: String::new(),
            wencai_timeout_sec: 25,
            wencai_min_interval_ms: 500,
            wencai_max_retries: 1,
            log_console: true,
            log_file: false,
            log_dir: data_dir.join("logs"),
            log_max_file_bytes: 2 * 1024 * 1024,
            log_max_files: 3,
            raw: toml::Value::Table(Default::default()),
        }
    }

    pub fn get_str(raw: &toml::Value, section: &str, key: &str) -> Option<String> {
        let v = raw.get(section)?.get(key)?;
        match v {
            toml::Value::String(s) => Some(s.clone()),
            toml::Value::Integer(i) => Some(i.to_string()),
            toml::Value::Float(f) => Some(f.to_string()),
            toml::Value::Boolean(b) => Some(b.to_string()),
            _ => None,
        }
    }

    pub fn get_i64(raw: &toml::Value, section: &str, key: &str) -> Option<i64> {
        let v = raw.get(section)?.get(key)?;
        match v {
            toml::Value::Integer(i) => Some(*i),
            toml::Value::Float(f) => Some(*f as i64),
            toml::Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    pub fn get_f64(raw: &toml::Value, section: &str, key: &str) -> Option<f64> {
        let v = raw.get(section)?.get(key)?;
        match v {
            toml::Value::Integer(i) => Some(*i as f64),
            toml::Value::Float(f) => Some(*f),
            toml::Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    /// 读取任意 [section].key（用于扩展配置）
    pub fn section_str(&self, section: &str, key: &str) -> Option<String> {
        Self::get_str(&self.raw, section, key)
    }

    /// `[cors].allow_origins` 支持 TOML 字符串（逗号分隔）或字符串数组
    fn cors_origins_raw(raw: &toml::Value) -> Option<String> {
        let v = raw.get("cors")?.get("allow_origins")?;
        match v {
            toml::Value::String(s) => Some(s.clone()),
            toml::Value::Array(arr) => Some(
                arr.iter()
                    .filter_map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            _ => None,
        }
    }
}

fn default_base_dir() -> PathBuf {
    // 开发/部署形态：可执行文件位于 <base>/target/{debug,release}/oneday-rs
    // 或 docker 内 WORKDIR /app；优先当前工作目录，其次可执行文件上溯。
    if let Ok(cwd) = env::current_dir() {
        if cwd.join("config.toml").is_file() || cwd.join("backend").is_dir() {
            return cwd;
        }
    }
    if let Ok(exe) = env::current_exe() {
        let mut p = exe.parent().map(Path::to_path_buf);
        while let Some(dir) = p {
            if dir.join("config.toml").is_file() {
                return dir;
            }
            p = dir.parent().map(Path::to_path_buf);
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn env_str(name: &str) -> Option<String> {
    env::var(name).ok().filter(|s| !s.is_empty())
}

fn parse_bool_setting(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn resolve_path(base: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        base.join(p)
    }
}

/// 配置摘要（脱敏后写启动日志）
pub fn redacted_summary(cfg: &Config) -> serde_json::Value {
    json!({
        "config_path": cfg.config_path.display().to_string(),
        "data_dir": cfg.data_dir.display().to_string(),
        "database_url": mask_url(&cfg.database_url),
        "report_dir": cfg.report_dir.display().to_string(),
        "web_dist": cfg.web_dist.display().to_string(),
        "serve_web": cfg.serve_web,
        "bind": cfg.bind,
        "fetch_retry": cfg.fetch_retry,
        "fetch_timeout": cfg.fetch_timeout,
        "tdx_enabled": cfg.tdx.enabled,
        "tdx_timeout_sec": cfg.tdx.timeout_sec,
        "tdx_auto_reconnect": cfg.tdx.auto_reconnect,
        "log_console": cfg.log_console,
        "log_file": cfg.log_file,
        "log_dir": cfg.log_dir.display().to_string(),
        "log_max_file_bytes": cfg.log_max_file_bytes,
        "log_max_files": cfg.log_max_files,
    })
}

fn mask_url(url: &str) -> String {
    // 隐藏 user:pass@ 部分
    if let Some(scheme_end) = url.find("://") {
        let rest = &url[scheme_end + 3..];
        if let Some(at) = rest.find('@') {
            return format!("{}://***@{}", &url[..scheme_end], &rest[at + 1..]);
        }
    }
    url.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_default_admin_password() {
        let dir =
            std::env::temp_dir().join(format!("oneday-cfg-default-pw-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let url = format!("sqlite:///{}", dir.join("stock.db").display());
        let mut cfg = Config::for_test(&dir, url);
        assert!(cfg.uses_default_admin_password());
        cfg.admin_password = "NewPass123!".into();
        assert!(!cfg.uses_default_admin_password());
        let _ = fs::remove_dir_all(&dir);
    }
}
