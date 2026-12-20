//! 统一日志初始化：控制台 + 文件双写，按日期滚动，自动清理过期日志。
//!
//! - 日志目录：`NEXORA_LOG_DIR`，默认 `./logs`
//! - 日志文件：`{服务名}.log.YYYY-MM-DD`，每天按本地日期滚动一个文件
//! - 保留天数：`NEXORA_LOG_RETENTION_DAYS`，默认 7 天，启动时及运行中每小时清理一次
//! - 日志级别：`RUST_LOG`，默认 `info`

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Days, Local, NaiveDate};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::fmt::time::ChronoLocal;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};

const DEFAULT_RETENTION_DAYS: u64 = 7;
const CLEANUP_INTERVAL: Duration = Duration::from_secs(3600);

/// 初始化日志，控制台输出到 stdout。
///
/// 返回的 guard 必须持有到进程结束，否则文件日志可能丢失缓冲内容。
pub fn init(service_name: &str) -> WorkerGuard {
    init_with_console(service_name, std::io::stdout)
}

/// 初始化日志，控制台输出到 stderr（用于 stdout 另有用途的程序，如 openapi）。
pub fn init_stderr(service_name: &str) -> WorkerGuard {
    init_with_console(service_name, std::io::stderr)
}

fn init_with_console<W>(service_name: &str, console: W) -> WorkerGuard
where
    W: for<'writer> tracing_subscriber::fmt::MakeWriter<'writer> + Send + Sync + 'static,
{
    let log_dir = std::env::var("NEXORA_LOG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("./logs"));
    if let Err(error) = fs::create_dir_all(&log_dir) {
        eprintln!("创建日志目录 {} 失败：{error}", log_dir.display());
    }
    let retention_days = std::env::var("NEXORA_LOG_RETENTION_DAYS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(DEFAULT_RETENTION_DAYS);

    let file_appender = LocalDailyFile::new(&log_dir, format!("{service_name}.log"))
        .unwrap_or_else(|error| panic!("创建日志文件失败（目录 {}）：{error}", log_dir.display()));
    let (file_writer, guard) = tracing_appender::non_blocking(file_appender);

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let timer = ChronoLocal::new("%Y-%m-%d %H:%M:%S%.3f".to_owned());

    let console_layer = fmt::layer().with_writer(console).with_timer(timer.clone());
    let file_layer = fmt::layer()
        .with_writer(file_writer)
        .with_ansi(false)
        .with_timer(timer);
    tracing_subscriber::registry()
        .with(filter)
        .with(console_layer)
        .with(file_layer)
        .init();

    tracing::info!(
        service = service_name,
        log_dir = %log_dir.display(),
        retention_days,
        "日志初始化完成"
    );
    cleanup_expired_logs(&log_dir, retention_days);
    spawn_cleanup_task(log_dir, retention_days);
    guard
}

/// 按本地日期滚动的日志文件 writer。
///
/// `tracing-appender` 的 `RollingFileAppender` 按 UTC 日期滚动，东八区 0:00–8:00
/// 的日志会写入前一天的文件，与清理逻辑的本地日期不一致，因此这里自行实现：
/// 每次写入时检查本地日期，跨天则切换到 `{prefix}.YYYY-MM-DD` 新文件。
struct LocalDailyFile {
    inner: Arc<Mutex<LocalDailyState>>,
    dir: Arc<PathBuf>,
    prefix: Arc<str>,
}

struct LocalDailyState {
    date: NaiveDate,
    file: fs::File,
}

impl LocalDailyFile {
    fn new(dir: &Path, prefix: String) -> io::Result<Self> {
        let date = Local::now().date_naive();
        let file = open_log_file(dir, &prefix, date)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(LocalDailyState { date, file })),
            dir: Arc::new(dir.to_path_buf()),
            prefix: Arc::from(prefix),
        })
    }
}

fn open_log_file(dir: &Path, prefix: &str, date: NaiveDate) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(format!("{prefix}.{date}")))
}

impl Write for LocalDailyFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let today = Local::now().date_naive();
        if today != state.date {
            // 打开新文件失败时继续写旧文件，下次写入再尝试滚动。
            if let Ok(file) = open_log_file(&self.dir, &self.prefix, today) {
                state.file = file;
                state.date = today;
            }
        }
        state.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.file.flush()
    }
}

/// 后台线程定期清理过期日志，进程退出时自动结束。
fn spawn_cleanup_task(log_dir: PathBuf, retention_days: u64) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(CLEANUP_INTERVAL);
            cleanup_expired_logs(&log_dir, retention_days);
        }
    });
}

/// 删除文件名中日期早于保留截止日的日志文件（`*.log.YYYY-MM-DD`）。
fn cleanup_expired_logs(log_dir: &Path, retention_days: u64) {
    let Some(cutoff) = Local::now()
        .date_naive()
        .checked_sub_days(Days::new(retention_days))
    else {
        return;
    };
    let entries = match fs::read_dir(log_dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(date) = log_file_date(name) else {
            continue;
        };
        if date < cutoff {
            if let Err(error) = fs::remove_file(entry.path()) {
                tracing::warn!(file = name, %error, "删除过期日志失败");
            } else {
                tracing::info!(file = name, "已删除过期日志");
            }
        }
    }
}

/// 从 `服务名.log.YYYY-MM-DD` 文件名中解析滚动日期。
fn log_file_date(name: &str) -> Option<NaiveDate> {
    let date_part = name.rsplit_once(".log.")?.1;
    if date_part.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rolling_file_date() {
        assert_eq!(
            log_file_date("nexora-api.log.2026-12-19"),
            NaiveDate::from_ymd_opt(2026, 12, 19)
        );
        assert_eq!(
            log_file_date("nexora-worker.log.2026-01-01"),
            NaiveDate::from_ymd_opt(2026, 1, 1)
        );
    }

    #[test]
    fn ignores_unrelated_files() {
        assert!(log_file_date("nexora-api.log").is_none());
        assert!(log_file_date("other.txt").is_none());
        assert!(log_file_date("nexora-api.log.2026-12-19.tmp").is_none());
        assert!(log_file_date("nexora-api.log.not-a-date").is_none());
    }

    #[test]
    fn removes_only_expired_logs() {
        let dir =
            std::env::temp_dir().join(format!("nexora-logging-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let today = Local::now().date_naive();
        let old = today - Days::new(30);
        let recent = today - Days::new(2);
        let old_file = dir.join(format!("nexora-api.log.{old}"));
        let recent_file = dir.join(format!("nexora-api.log.{recent}"));
        let unrelated = dir.join("keep.txt");
        fs::write(&old_file, "old").unwrap();
        fs::write(&recent_file, "recent").unwrap();
        fs::write(&unrelated, "keep").unwrap();

        cleanup_expired_logs(&dir, 7);

        assert!(!old_file.exists(), "超过保留期的日志应被删除");
        assert!(recent_file.exists(), "保留期内的日志应保留");
        assert!(unrelated.exists(), "非日志文件不应被删除");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn daily_writer_uses_local_date_file() {
        let dir =
            std::env::temp_dir().join(format!("nexora-logging-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let mut writer = LocalDailyFile::new(&dir, "svc.log".to_owned()).unwrap();
        writer.write_all(b"hello").unwrap();
        writer.flush().unwrap();
        drop(writer);

        let path = dir.join(format!("svc.log.{}", Local::now().date_naive()));
        assert_eq!(fs::read_to_string(path).unwrap(), "hello");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn daily_writer_rolls_to_new_file_after_midnight() {
        let dir =
            std::env::temp_dir().join(format!("nexora-logging-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let today = Local::now().date_naive();
        let yesterday = today - Days::new(1);
        let mut writer = LocalDailyFile::new(&dir, "svc.log".to_owned()).unwrap();
        // 模拟跨天：writer 仍持有昨天打开的文件。
        {
            let mut state = writer.inner.lock().unwrap();
            state.date = yesterday;
            state.file = open_log_file(&dir, "svc.log", yesterday).unwrap();
        }
        writer.write_all(b"new-day").unwrap();
        writer.flush().unwrap();
        drop(writer);

        let today_file = dir.join(format!("svc.log.{today}"));
        let yesterday_file = dir.join(format!("svc.log.{yesterday}"));
        assert_eq!(fs::read_to_string(today_file).unwrap(), "new-day");
        assert_eq!(fs::read_to_string(yesterday_file).unwrap(), "");
        fs::remove_dir_all(&dir).unwrap();
    }
}
