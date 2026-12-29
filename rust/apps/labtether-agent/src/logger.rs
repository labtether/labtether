//! Plain log lines with a UTC timestamp, written to standard error or a
//! size-rotated log file (`LABTETHER_LOG_FILE`, used by the Windows Service).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use labtether_agent_config::LogLevel;
use log::{Level, LevelFilter, Log, Metadata, Record};

/// Maximum size of the log file before rotating to `<name>.1` (10 MiB).
const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;
const LOG_FILE_VAR: &str = "LABTETHER_LOG_FILE";

struct FileSink {
    path: PathBuf,
    max_bytes: u64,
}

impl FileSink {
    fn append(&self, line: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        if fs::metadata(&self.path).is_ok_and(|meta| meta.len() >= self.max_bytes) {
            let mut backup = self.path.as_os_str().to_os_string();
            backup.push(".1");
            let backup = PathBuf::from(backup);
            let _ = fs::remove_file(&backup);
            let _ = fs::rename(&self.path, &backup);
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line)
    }
}

static FILE_SINK: OnceLock<Mutex<Option<FileSink>>> = OnceLock::new();

fn sink_cell() -> &'static Mutex<Option<FileSink>> {
    FILE_SINK.get_or_init(|| Mutex::new(None))
}

struct AgentLogger;

impl Log for AgentLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= log::max_level() && metadata.target().starts_with("labtether")
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let level = match record.level() {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        };
        let line = format!("{} {level} {}\n", utc_now(), record.args());
        write_line(line.as_bytes());
    }

    fn flush(&self) {}
}

fn write_line(bytes: &[u8]) {
    let guard = sink_cell().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(sink) = guard.as_ref()
        && sink.append(bytes).is_ok()
    {
        return;
    }
    drop(guard);
    let _ = std::io::stderr().lock().write_all(bytes);
}

static LOGGER: AgentLogger = AgentLogger;

fn env_log_file() -> Option<PathBuf> {
    let raw = std::env::var(LOG_FILE_VAR).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

/// Installs the logger at `level`, honouring `LABTETHER_LOG_FILE` when set.
pub fn init(level: LogLevel) {
    init_with_file(level, env_log_file());
}

/// Installs the logger at `level`, optionally writing lines to `log_file`.
pub fn init_with_file(level: LogLevel, log_file: Option<PathBuf>) {
    if let Some(path) = log_file {
        let mut guard = sink_cell().lock().unwrap_or_else(PoisonError::into_inner);
        *guard = Some(FileSink {
            path,
            max_bytes: MAX_LOG_BYTES,
        });
    }
    let filter = match level {
        LogLevel::Error => LevelFilter::Error,
        LogLevel::Warn => LevelFilter::Warn,
        LogLevel::Info => LevelFilter::Info,
        LogLevel::Debug => LevelFilter::Debug,
    };
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(filter);
}

/// `YYYY-MM-DDTHH:MM:SSZ` without a date library.
fn utc_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::FileSink;

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    // Fault: log times off by a day around month or leap-year ends.
    #[test]
    fn civil_dates_are_right() {
        assert_eq!(super::civil_from_days(0), (1970, 1, 1));
        assert_eq!(super::civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(super::civil_from_days(20_772), (2026, 11, 15));
    }

    /// Risk: unbounded Windows Service log files could fill `C:\ProgramData\LabTether`.
    #[test]
    fn file_sink_appends_and_rotates_at_cap() {
        let dir = std::env::temp_dir().join(format!(
            "lt-logger-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("agent.log");
        let sink = FileSink {
            path: path.clone(),
            max_bytes: 16,
        };
        sink.append(b"0123456789abcdef\n").unwrap();
        sink.append(b"second-line\n").unwrap();

        let backup = PathBuf::from(format!("{}.1", path.display()));
        assert_eq!(fs::read_to_string(&backup).unwrap(), "0123456789abcdef\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "second-line\n");
        let _ = fs::remove_dir_all(&dir);
    }
}
