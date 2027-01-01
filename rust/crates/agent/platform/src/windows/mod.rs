//! Windows defaults, output parsers and safe command wrappers for the Rust agent.
//!
//! Pure parsers and validators always compile so Linux, macOS and Windows run
//! the same unit tests. Live calls live in `live.rs` under
//! `#[cfg(target_os = "windows")]` and invoke `sc.exe` or read-only PowerShell
//! CIM queries with explicit argument arrays, no shell interpolation and no
//! `unsafe` code.

use std::collections::BTreeMap;
use std::path::PathBuf;

#[cfg(target_os = "windows")]
mod live;
#[cfg(target_os = "windows")]
pub use live::*;

pub mod lookpath;
#[cfg(target_os = "windows")]
pub use lookpath::{LookPathError, command_exists, look_path};

#[cfg(target_os = "windows")]
pub mod process;
#[cfg(target_os = "windows")]
pub mod process_handle;
#[cfg(target_os = "windows")]
pub mod processes;
#[cfg(target_os = "windows")]
pub mod scoped_fs;

mod runtime;
#[cfg(target_os = "windows")]
pub use runtime::*;

/// Default Windows shared state directory parent.
pub const DEFAULT_WINDOWS_PROGRAM_DATA: &str = r"C:\ProgramData";
/// Default Windows Service Control Manager name for the LabTether agent.
pub const DEFAULT_WINDOWS_SERVICE_NAME: &str = "LabTetherAgent";
/// Default agent configuration filename inside the state directory.
pub const DEFAULT_WINDOWS_CONFIG_FILE: &str = "agent-config.json";
/// Default enrollment token filename inside the state directory.
pub const DEFAULT_WINDOWS_TOKEN_FILE: &str = "agent-token";
/// Default device private key filename inside the state directory.
pub const DEFAULT_WINDOWS_DEVICE_KEY_FILE: &str = "device-key";
/// Default device public key filename inside the state directory.
pub const DEFAULT_WINDOWS_DEVICE_PUBLIC_KEY_FILE: &str = "device-key.pub";
/// Default device fingerprint filename inside the state directory.
pub const DEFAULT_WINDOWS_DEVICE_FINGERPRINT_FILE: &str = "device-fingerprint";
/// Maximum length accepted by Windows Service Control Manager for a service name.
pub const MAX_WINDOWS_SERVICE_NAME_LEN: usize = 256;
/// Hub platform identifier matching Go's `runtime.GOOS` on Windows.
pub const WINDOWS_PLATFORM: &str = "windows";

/// Runtime state reported by `sc.exe query`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceRuntimeState {
    Running,
    Stopped,
    StartPending,
    StopPending,
    Unknown,
}

impl ServiceRuntimeState {
    /// Wire-friendly lowercase name for the service state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::StartPending => "start_pending",
            Self::StopPending => "stop_pending",
            Self::Unknown => "unknown",
        }
    }
}

/// Windows OS edition and build parsed from `Win32_OperatingSystem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsHostInfo {
    pub os_name: String,
    pub os_edition: String,
    pub os_build: String,
    pub os_pretty_name: String,
}

impl WindowsHostInfo {
    /// Converts parsed OS fields into Hub metadata keys, omitting empty optional fields.
    pub fn to_metadata(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (key, value) in [
            ("os_name", self.os_name.as_str()),
            ("os_edition", self.os_edition.as_str()),
            ("os_build", self.os_build.as_str()),
            ("os_pretty_name", self.os_pretty_name.as_str()),
        ] {
            if !value.trim().is_empty() {
                out.insert(key.to_owned(), value.to_owned());
            }
        }
        out
    }
}

/// Capacity metrics for one fixed logical drive (`DriveType=3`).
#[derive(Debug, Clone, PartialEq)]
pub struct WindowsDiskMetric {
    pub device_id: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub used_percent: f64,
}

/// Physical memory usage parsed from `Win32_OperatingSystem` KiB fields.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowsMemoryMetric {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub used_percent: f64,
}

pub(crate) fn strip_bom(input: &str) -> &str {
    input.strip_prefix('\u{feff}').unwrap_or(input)
}

fn used_percent(used: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        ((used as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
    }
}

/// Returns the default Windows agent config directory under `ProgramData`.
///
/// Falls back to `C:\ProgramData\LabTether` when `program_data` is missing,
/// blank, only separators, or contains control characters.
pub fn windows_default_config_dir(program_data: Option<&str>) -> PathBuf {
    let base = program_data
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.bytes().any(|b| b < 0x20 || b == 0x7f))
        .unwrap_or(DEFAULT_WINDOWS_PROGRAM_DATA);
    let trimmed = base.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return PathBuf::from(format!(r"{DEFAULT_WINDOWS_PROGRAM_DATA}\LabTether"));
    }
    let is_drive = trimmed.len() >= 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':';
    if cfg!(windows) || trimmed.contains('\\') || is_drive {
        let normalized = if is_drive {
            trimmed.replace('/', "\\")
        } else {
            trimmed.to_owned()
        };
        PathBuf::from(format!(r"{normalized}\LabTether"))
    } else {
        PathBuf::from(trimmed).join("LabTether")
    }
}

/// Parses the `STATE` line from `sc.exe query <service>` output.
///
/// Prefers the invariant numeric SCM state code when present so malformed
/// combinations like `99 RUNNING` or paused states (`7 PAUSED`) return `Unknown`.
pub fn parse_sc_query_state(output: &str) -> ServiceRuntimeState {
    for line in strip_bom(output).lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("STATE") {
            continue;
        }
        let Some(first) = value.split_whitespace().next() else {
            return ServiceRuntimeState::Unknown;
        };
        if let Ok(code) = first.parse::<u32>() {
            return match code {
                1 => ServiceRuntimeState::Stopped,
                2 => ServiceRuntimeState::StartPending,
                3 => ServiceRuntimeState::StopPending,
                4 => ServiceRuntimeState::Running,
                _ => ServiceRuntimeState::Unknown,
            };
        }
        return match first.to_ascii_uppercase().as_str() {
            "STOPPED" => ServiceRuntimeState::Stopped,
            "START_PENDING" => ServiceRuntimeState::StartPending,
            "STOP_PENDING" => ServiceRuntimeState::StopPending,
            "RUNNING" => ServiceRuntimeState::Running,
            _ => ServiceRuntimeState::Unknown,
        };
    }
    ServiceRuntimeState::Unknown
}

/// Builds `WindowsHostInfo` from `Win32_OperatingSystem` `Caption` and `BuildNumber`.
pub fn parse_windows_os_version(caption: &str, build: &str) -> WindowsHostInfo {
    let os_edition = strip_bom(caption).trim().to_owned();
    let raw_build = strip_bom(build).trim();
    let os_build = if raw_build.bytes().any(|b| b.is_ascii_digit())
        && raw_build.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        raw_build.to_owned()
    } else {
        String::new()
    };
    let os_pretty_name = match (os_edition.is_empty(), os_build.is_empty()) {
        (false, false) => format!("{os_edition} (build {os_build})"),
        (false, true) => os_edition.clone(),
        (true, false) => format!("Windows (build {os_build})"),
        (true, true) => "Windows".to_owned(),
    };
    WindowsHostInfo {
        os_name: "Windows".to_owned(),
        os_edition,
        os_build,
        os_pretty_name,
    }
}

fn split_csv_line(line: &str) -> Option<Vec<String>> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if in_quotes && chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
            }
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                fields.push(current.trim().to_owned());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if in_quotes {
        return None;
    }
    fields.push(current.trim().to_owned());
    Some(fields)
}

/// Parses CSV rows containing `DeviceID`, `Size` and `FreeSpace` columns in bytes.
///
/// Accepts PowerShell `ConvertTo-Csv` output (with or without `#TYPE` lines)
/// and reordered headers. Skips rows with missing, zero or invalid sizes, or
/// where free space exceeds total size.
pub fn parse_windows_disk_csv(csv: &str) -> Vec<WindowsDiskMetric> {
    let mut indices: Option<(usize, usize, usize)> = None;
    let mut metrics = Vec::new();
    for raw_line in strip_bom(csv).lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(fields) = split_csv_line(line) else {
            continue;
        };
        let Some((device_idx, size_idx, free_idx)) = indices else {
            let find = |name: &str| fields.iter().position(|f| f.eq_ignore_ascii_case(name));
            if let (Some(d), Some(s), Some(f)) = (find("DeviceID"), find("Size"), find("FreeSpace"))
            {
                indices = Some((d, s, f));
            }
            continue;
        };
        let (Some(dev), Some(size), Some(free)) = (
            fields.get(device_idx),
            fields.get(size_idx),
            fields.get(free_idx),
        ) else {
            continue;
        };
        let device_id = dev.trim();
        if device_id.is_empty() {
            continue;
        }
        let (Ok(total_bytes), Ok(free_bytes)) = (size.parse::<u64>(), free.parse::<u64>()) else {
            continue;
        };
        if total_bytes == 0 || free_bytes > total_bytes {
            continue;
        }
        let used_bytes = total_bytes - free_bytes;
        metrics.push(WindowsDiskMetric {
            device_id: device_id.to_owned(),
            total_bytes,
            free_bytes,
            used_bytes,
            used_percent: used_percent(used_bytes, total_bytes),
        });
    }
    metrics
}

/// Parses `TotalVisibleMemorySize` and `FreePhysicalMemory` (in KiB) key-value output.
///
/// Accepts `key=value` or `key: value` lines. Returns `None` if either field is
/// missing, invalid, overflows bytes, reports zero total memory, or has free > total.
pub fn parse_windows_memory_kv(output: &str) -> Option<WindowsMemoryMetric> {
    let mut total_kib: Option<u64> = None;
    let mut free_kib: Option<u64> = None;
    for raw_line in strip_bom(output).lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=').or_else(|| line.split_once(':')) else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "totalvisiblememorysize" => total_kib = Some(value.parse::<u64>().ok()?),
            "freephysicalmemory" => free_kib = Some(value.parse::<u64>().ok()?),
            _ => {}
        }
    }
    let total_bytes = total_kib?.checked_mul(1024)?;
    let free_bytes = free_kib?.checked_mul(1024)?;
    if total_bytes == 0 || free_bytes > total_bytes {
        return None;
    }
    let used_bytes = total_bytes - free_bytes;
    Some(WindowsMemoryMetric {
        total_bytes,
        free_bytes,
        used_bytes,
        used_percent: used_percent(used_bytes, total_bytes),
    })
}

/// Validates a Windows service name strictly before passing it to `sc.exe`.
///
/// Accepts 1..=256 ASCII bytes matching `[A-Za-z0-9][A-Za-z0-9._-]*` with no
/// `..` sequence, rejecting flags, path separators, whitespace and metacharacters.
pub fn validate_windows_service_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("service name must not be empty".to_owned());
    }
    if name.len() > MAX_WINDOWS_SERVICE_NAME_LEN {
        return Err(format!(
            "service name exceeds {MAX_WINDOWS_SERVICE_NAME_LEN} bytes"
        ));
    }
    if name.contains("..") {
        return Err("service name must not contain '..'".to_owned());
    }
    let mut chars = name.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return Err("service name must start with an ASCII letter or digit".to_owned());
    }
    if let Some(bad) = chars.find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
    {
        return Err(format!(
            "service name contains disallowed character {bad:?}"
        ));
    }
    Ok(())
}

/// Checks the name of a service that Windows already has, like `MSSQL$SQLEXPRESS` or
/// `Bonjour Service`. It only goes to the service control manager, never to a command line,
/// so the rules are those of Windows itself.
pub fn validate_existing_service_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.encode_utf16().count() > MAX_WINDOWS_SERVICE_NAME_LEN {
        return Err(format!(
            "a service name has 1 to {MAX_WINDOWS_SERVICE_NAME_LEN} characters"
        ));
    }
    if name
        .chars()
        .any(|c| matches!(c, '/' | '\\') || c.is_control())
    {
        return Err("a service name has no slashes or control characters".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
