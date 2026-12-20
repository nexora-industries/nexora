use std::{
    fs,
    path::{Path, PathBuf},
};

use chrono::{Local, NaiveDate};
use tracing_appender::{non_blocking::WorkerGuard, rolling::Rotation};
use tracing_subscriber::{
    EnvFilter, Layer,
    fmt::{self, format::FmtSpan},
    layer::SubscriberExt,
    util::SubscriberInitExt,
};

const LOG_FILE_PREFIX: &str = "agent-runtime";
const LOG_FILE_SUFFIX: &str = "log";
pub const DEFAULT_RETENTION_DAYS: u32 = 7;

pub fn init_from_env() -> Result<WorkerGuard, String> {
    let log_dir = std::env::var_os("NEXORA_LOG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(default_log_dir);
    let retention_days = std::env::var("NEXORA_LOG_RETENTION_DAYS")
        .ok()
        .map(|value| {
            value
                .parse::<u32>()
                .ok()
                .filter(|days| *days > 0)
                .ok_or_else(|| "NEXORA_LOG_RETENTION_DAYS 必须是大于 0 的整数".to_string())
        })
        .transpose()?
        .unwrap_or(DEFAULT_RETENTION_DAYS);
    let filter = if std::env::var_os("RUST_LOG").is_some() {
        EnvFilter::try_from_default_env().map_err(|error| format!("RUST_LOG 配置无效：{error}"))?
    } else {
        EnvFilter::new("info")
    };

    let appender = tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .filename_suffix(LOG_FILE_SUFFIX)
        // Keep today plus the preceding retention window. The explicit cleanup
        // below also handles old files when the process restarts on the same day.
        .max_log_files(retention_days as usize + 1)
        .build(&log_dir)
        .map_err(|error| format!("无法初始化日志目录 {}：{error}", log_dir.display()))?;
    if let Err(error) = cleanup_expired_logs(&log_dir, Local::now().date_naive(), retention_days) {
        eprintln!(
            "agent-runtime log cleanup failed directory={}: {error}",
            log_dir.display()
        );
    }

    let (file_writer, guard) = tracing_appender::non_blocking(appender);
    let console = fmt::layer()
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .with_span_events(FmtSpan::NONE)
        .with_filter(filter.clone());
    let file = fmt::layer()
        .with_ansi(false)
        .with_writer(file_writer)
        .with_span_events(FmtSpan::NONE)
        .with_filter(filter);
    tracing_subscriber::registry()
        .with(console)
        .with(file)
        .try_init()
        .map_err(|error| format!("无法初始化日志：{error}"))?;

    tracing::info!(
        directory = %log_dir.display(),
        retention_days,
        "日志已初始化：控制台与按天滚动文件"
    );
    Ok(guard)
}

fn default_log_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(path).join("nexora-agent-runtime/logs");
    }
    if let Some(path) = std::env::var_os("HOME") {
        return PathBuf::from(path).join(".local/state/nexora-agent-runtime/logs");
    }
    std::env::temp_dir().join("nexora-agent-runtime/logs")
}

fn cleanup_expired_logs(
    directory: &Path,
    today: NaiveDate,
    retention_days: u32,
) -> std::io::Result<()> {
    let cutoff = today - chrono::Duration::days(i64::from(retention_days));
    let mut first_error = None;
    for entry in fs::read_dir(directory)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                first_error.get_or_insert(error);
                continue;
            }
        };
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some(date) = log_file_date(file_name) else {
            continue;
        };
        if date < cutoff
            && let Err(error) = fs::remove_file(entry.path())
        {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn log_file_date(file_name: &str) -> Option<NaiveDate> {
    let date = file_name
        .strip_prefix(LOG_FILE_PREFIX)?
        .strip_prefix('.')?
        .strip_suffix(LOG_FILE_SUFFIX)?
        .strip_suffix('.')?;
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_deletes_only_expired_runtime_log_files() {
        let directory = std::env::temp_dir().join(format!(
            "nexora-agent-runtime-logging-test-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&directory).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 19).unwrap();
        let expired = directory.join("agent-runtime.2026-12-11.log");
        let cutoff = directory.join("agent-runtime.2026-12-12.log");
        let recent = directory.join("agent-runtime.2026-12-18.log");
        let unrelated = directory.join("other.2026-12-01.log");
        let invalid = directory.join("agent-runtime.not-a-date.log");
        for path in [&expired, &cutoff, &recent, &unrelated, &invalid] {
            fs::write(path, "test").unwrap();
        }

        cleanup_expired_logs(&directory, today, DEFAULT_RETENTION_DAYS).unwrap();

        assert!(!expired.exists());
        assert!(cutoff.exists());
        assert!(recent.exists());
        assert!(unrelated.exists());
        assert!(invalid.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn parses_only_daily_runtime_log_names() {
        assert_eq!(
            log_file_date("agent-runtime.2026-12-19.log"),
            NaiveDate::from_ymd_opt(2026, 12, 19)
        );
        assert_eq!(log_file_date("agent-runtime.2026-12-19.txt"), None);
        assert_eq!(log_file_date("other.2026-12-19.log"), None);
        assert_eq!(log_file_date("agent-runtime.2026-02-30.log"), None);
    }
}
