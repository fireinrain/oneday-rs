//! 应用日志初始化：控制台 + 按大小轮转的文件日志。
//!
//! - 日志门面沿用 `tracing` / `tracing-subscriber`（全项目已有 `tracing::*` 宏）；
//! - 文件轮转使用成熟的 `file-rotate`（MIT）：默认单文件上限 2 MiB、总文件数 3
//!   （`oneday-rs.log` 活跃文件 + `.1`/`.2` 两个归档，即 1+2），严格按字节切分；
//! - 级别过滤继续由 `RUST_LOG` 控制（默认 `info,tower_http=warn,sqlx=warn`）；
//! - 文件初始化失败（目录不可写等）只告警并回退控制台，不阻断服务启动。
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use file_rotate::compression::Compression;
use file_rotate::suffix::AppendCount;
use file_rotate::{ContentLimit, FileRotate};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter, Layer};

use crate::config::Config;

pub const LOG_FILE_NAME: &str = "oneday-rs.log";
pub const DEFAULT_FILTER: &str = "info,tower_http=warn,sqlx=warn";

/// 包装 `FileRotate` 为可克隆的 `tracing` 写入器（每次事件写入时加锁）。
#[derive(Clone)]
pub struct SharedFileWriter {
    inner: Arc<Mutex<FileRotate<AppendCount>>>,
}

pub struct SharedFileGuard {
    inner: Arc<Mutex<FileRotate<AppendCount>>>,
}

impl Write for SharedFileGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("日志文件锁已中毒"))?;
        guard.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("日志文件锁已中毒"))?;
        guard.flush()
    }
}

impl<'a> MakeWriter<'a> for SharedFileWriter {
    type Writer = SharedFileGuard;

    fn make_writer(&'a self) -> Self::Writer {
        SharedFileGuard {
            inner: self.inner.clone(),
        }
    }
}

/// 构建文件轮转写入器。
///
/// - `max_bytes`：单文件最大字节数（严格不超过，由 `ContentLimit::Bytes` 按字节切分）；
/// - `max_files`：文件总数（含活跃文件）。`3` = 活跃 `oneday-rs.log` + `.1` + `.2`。
pub fn build_file_writer(
    dir: &Path,
    max_bytes: usize,
    max_files: usize,
) -> io::Result<SharedFileWriter> {
    if max_bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "max_bytes 必须大于 0",
        ));
    }
    if max_files < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "max_files 必须 >= 2（至少 1 个活跃文件 + 1 个归档）",
        ));
    }
    fs::create_dir_all(dir)?;
    let path: PathBuf = dir.join(LOG_FILE_NAME);
    // `file-rotate` 内部打开失败时会静默降级为不写文件；这里预检查一次权限/路径。
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    // AppendCount 的参数是“归档文件数量”（不含活跃文件）。
    let archives = max_files.saturating_sub(1);
    let inner = FileRotate::new(
        path,
        AppendCount::new(archives),
        ContentLimit::Bytes(max_bytes),
        Compression::None,
        None,
    );
    Ok(SharedFileWriter {
        inner: Arc::new(Mutex::new(inner)),
    })
}

fn env_filter() -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER))
}

/// 按配置初始化全局日志订阅者（console 与 file 可独立开关）。
///
/// 重复调用或已经初始化过订阅者不会 panic，只打印告警。
pub fn init(config: &Config) {
    let console_enabled = config.log_console;
    let file_enabled = config.log_file;
    if !console_enabled && !file_enabled {
        eprintln!("[logging] console 与 file 均关闭，未初始化日志输出");
        return;
    }
    if console_enabled && file_enabled {
        match build_file_writer(
            &config.log_dir,
            config.log_max_file_bytes as usize,
            config.log_max_files,
        ) {
            Ok(writer) => {
                let res = init_subscriber_console_and_file(writer);
                if let Err(e) = res {
                    eprintln!("[logging] 日志初始化失败（已跳过）：{e}");
                }
            }
            Err(e) => {
                eprintln!(
                    "[logging] 文件日志初始化失败（{}）：{e}；回退为仅控制台输出",
                    config.log_dir.display()
                );
                if let Err(e) = init_subscriber_console_only() {
                    eprintln!("[logging] 控制台日志初始化失败：{e}");
                }
            }
        }
    } else if console_enabled {
        if let Err(e) = init_subscriber_console_only() {
            eprintln!("[logging] 控制台日志初始化失败：{e}");
        }
    } else {
        match build_file_writer(
            &config.log_dir,
            config.log_max_file_bytes as usize,
            config.log_max_files,
        ) {
            Ok(writer) => {
                if let Err(e) = init_subscriber_file_only(writer) {
                    eprintln!("[logging] 文件日志初始化失败：{e}");
                }
            }
            Err(e) => {
                eprintln!(
                    "[logging] 文件日志初始化失败（{}）：{e}（console 已关闭）",
                    config.log_dir.display()
                );
            }
        }
    }
}

fn init_subscriber_console_only() -> Result<(), String> {
    let console = fmt::layer()
        .with_target(true)
        .with_writer(io::stdout)
        .with_filter(env_filter());
    tracing_subscriber::registry()
        .with(console)
        .try_init()
        .map_err(|e| e.to_string())
}

fn init_subscriber_file_only(writer: SharedFileWriter) -> Result<(), String> {
    let file = fmt::layer()
        .with_target(true)
        .with_ansi(false)
        .with_writer(writer)
        .with_filter(env_filter());
    tracing_subscriber::registry()
        .with(file)
        .try_init()
        .map_err(|e| e.to_string())
}

fn init_subscriber_console_and_file(writer: SharedFileWriter) -> Result<(), String> {
    let console = fmt::layer()
        .with_target(true)
        .with_writer(io::stdout)
        .with_filter(env_filter());
    let file = fmt::layer()
        .with_target(true)
        .with_ansi(false)
        .with_writer(writer)
        .with_filter(env_filter());
    tracing_subscriber::registry()
        .with(console)
        .with(file)
        .try_init()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "oneday-log-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn file_writer_rotates_one_active_plus_two_archives_within_size_limit() {
        let dir = temp_dir("rotate");
        let max_bytes = 1024usize;
        let writer = build_file_writer(&dir, max_bytes, 3).unwrap();
        let mut stream: Vec<u8> = Vec::new();
        for i in 0..12 {
            let mut w = writer.make_writer();
            let line = format!("entry-{i:04}-{}\n", "x".repeat(600));
            stream.extend_from_slice(line.as_bytes());
            w.write_all(line.as_bytes()).unwrap();
            w.flush().unwrap();
        }
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().to_string()))
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(
            sorted,
            vec![
                "oneday-rs.log".to_string(),
                "oneday-rs.log.1".to_string(),
                "oneday-rs.log.2".to_string()
            ],
            "应只保留 1 活跃 + 2 归档（1+2）"
        );
        for name in &sorted {
            let len = fs::metadata(dir.join(name)).unwrap().len() as usize;
            assert!(len <= max_bytes, "{name} 超过上限：{len} > {max_bytes}");
        }
        // 时间顺序：.2 最旧 -> .1 -> 活跃文件；内容应严格等于输入流的最后 3*max_bytes 字节
        let mut all = Vec::new();
        for name in ["oneday-rs.log.2", "oneday-rs.log.1", "oneday-rs.log"] {
            all.extend_from_slice(&fs::read(dir.join(name)).unwrap());
        }
        assert!(all.len() <= 3 * max_bytes);
        assert!(all.len() > 2 * max_bytes, "应保留两个完整归档加当前片段");
        assert_eq!(all, stream[stream.len() - all.len()..]);
        assert!(all.ends_with(format!("entry-0011-{}\n", "x".repeat(600)).as_bytes()));
        assert!(!all.starts_with(b"entry-0000-"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_file_writer_rejects_invalid_limits() {
        let dir = temp_dir("invalid");
        assert!(build_file_writer(&dir, 0, 3).is_err());
        assert!(build_file_writer(&dir, 1024, 1).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_logging_fields_have_expected_defaults() {
        let dir = temp_dir("cfg");
        let cfg = Config::for_test(&dir, format!("sqlite:///{}/stock.db", dir.display()));
        assert!(cfg.log_console);
        assert!(!cfg.log_file);
        assert_eq!(cfg.log_max_file_bytes, 2 * 1024 * 1024);
        assert_eq!(cfg.log_max_files, 3);
        assert_eq!(cfg.log_dir, dir.join("logs"));
        let _ = fs::remove_dir_all(&dir);
    }
}
