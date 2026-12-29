//! Native macOS process listing and name lookup backed by `libproc`
//! (`labtether-agent-macos-sys`) with zero `/bin/ps` subprocesses.

use std::collections::HashMap;
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use labtether_agent_macos_sys as sys;

use crate::procps::TextMode;

/// One row of the process list, matching `linux::processes::ProcessRow`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessRow {
    pub pid: i64,
    pub name: String,
    pub user: String,
    pub cpu_pct: f64,
    pub mem_pct: f64,
    /// Resident memory in KiB.
    pub mem_rss: i64,
    pub command: String,
}

fn sanitize(text: &str, mode: TextMode) -> String {
    match mode {
        TextMode::Utf8 => text
            .chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .collect(),
        TextMode::Plain => text
            .bytes()
            .map(|b| match b {
                0x00..=0x1f | 0x7f => '.',
                0x80..=0xff => '?',
                _ => char::from(b),
            })
            .collect(),
    }
}

fn round_tenth(value: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        return 0.0;
    }
    (value * 10.0).round() / 10.0
}

/// Lists all readable macOS processes without spawning `/bin/ps`.
pub fn process_list(mode: TextMode) -> io::Result<Vec<ProcessRow>> {
    let raw = sys::list_processes()?;
    let total_mem = sys::sysctl_u64("hw.memsize").unwrap_or(0) as f64;
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut users: HashMap<u32, String> = HashMap::new();
    let mut rows = Vec::with_capacity(raw.len());

    for entry in raw {
        let user = users
            .entry(entry.uid)
            .or_insert_with(|| sanitize(&sys::username_for_uid(entry.uid), mode))
            .clone();
        let start_ns = entry
            .start_sec
            .saturating_mul(1_000_000_000)
            .saturating_add(entry.start_usec.saturating_mul(1_000));
        let elapsed_ns = now_ns.saturating_sub(start_ns);
        let cpu_pct = if elapsed_ns > 0 {
            round_tenth((entry.cpu_total_ns as f64 / elapsed_ns as f64) * 100.0)
        } else {
            0.0
        };
        let mem_pct = if total_mem > 0.0 {
            round_tenth((entry.resident_bytes as f64 / total_mem) * 100.0)
        } else {
            0.0
        };
        let mem_rss = i64::try_from(entry.resident_bytes / 1024).unwrap_or(i64::MAX);
        rows.push(ProcessRow {
            pid: i64::from(entry.pid),
            name: sanitize(&entry.name, mode),
            user,
            cpu_pct,
            mem_pct,
            mem_rss,
            command: sanitize(&entry.command, mode),
        });
    }
    Ok(rows)
}

/// Returns the current process name of `pid`, or `None` when absent.
pub fn process_name(pid: i64, mode: TextMode) -> Option<String> {
    let pid = i32::try_from(pid).ok()?;
    let (_, name) = sys::process_identity(pid).ok()?;
    Some(sanitize(&name, mode))
}
