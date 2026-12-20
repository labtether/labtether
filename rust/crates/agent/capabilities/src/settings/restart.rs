//! Systemd service restart helper and loop-prevention record for restart-only
//! settings. Ported from Go's `settings_restart.go` and
//! `settings_restart_linux.go`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use labtether_agent_config::agent_settings::utc_rfc3339_now;
use labtether_agent_config::files::read_bounded;
use labtether_agent_config::{ParentPid, Settings, settings_file};
use labtether_agent_core::fsutil;
use labtether_agent_security::RunRequest;
use serde::{Deserialize, Serialize};

use crate::Commands;

/// Delay letting `agent.settings.applied` and `agent.settings.state` flush to
/// the Hub before systemd sends SIGTERM.
pub(crate) const DEFAULT_RESTART_DELAY: Duration = Duration::from_secs(2);

/// Window during which identical pending restart values will not trigger a
/// second restart (prevents restart loops if a file or env overrides them).
const RESTART_REPEAT_WINDOW_SECS: i64 = 10 * 60;
const MAX_RESTART_RECORD_BYTES: u64 = 64 * 1024;
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) type RestartFn = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

#[derive(Debug, Serialize, Deserialize)]
struct RestartRecord {
    values: BTreeMap<String, String>,
    at: String,
}

/// Returns a restart callback through systemd when systemd runs this agent as
/// a service, or `None` otherwise (including when managed by a native wrapper
/// via `LABTETHER_PARENT_PID`).
pub(crate) fn service_manager_restart(
    settings: &Settings,
    commands: &Commands,
) -> Option<RestartFn> {
    if settings.parent_pid != ParentPid::Unset {
        return None;
    }
    let invocation_id = std::env::var("INVOCATION_ID").ok()?;
    if invocation_id.trim().is_empty() {
        return None;
    }
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let (unit, user_unit) = systemd_service_from_cgroup(&cgroup)?;
    let mut args = Vec::with_capacity(4);
    if user_unit {
        args.push("--user".to_owned());
    }
    args.push("--no-block".to_owned());
    args.push("restart".to_owned());
    args.push(unit);
    let policy = Arc::clone(&commands.policy);
    Some(Arc::new(move || {
        let mut req = RunRequest::new("systemctl", args.iter().map(String::as_str));
        req.timeout = Some(SYSTEMCTL_TIMEOUT);
        match policy.run(&req) {
            Ok(out) if out.succeeded() => Ok(()),
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.output);
                Err(format!(
                    "systemctl {}: exit {:?}: {}",
                    args.join(" "),
                    out.status.code(),
                    text.trim()
                ))
            }
            Err(err) => Err(format!("systemctl {}: {err}", args.join(" "))),
        }
    }))
}

/// Parses `/proc/self/cgroup` for the `.service` unit holding this process
/// (cgroup v2 `0::/system.slice/labtether-agent.service` or cgroup v1
/// `1:name=systemd:/...`). Only the last path segment counts so scopes or
/// `user@<uid>.service` are never mistaken for the agent service.
pub(crate) fn systemd_service_from_cgroup(data: &str) -> Option<(String, bool)> {
    for line in data.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.splitn(3, ':');
        let (Some(hier), Some(controllers), Some(path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if hier != "0" && controllers != "name=systemd" {
            continue;
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        if !name.ends_with(".service") || name.starts_with("user@") {
            continue;
        }
        return Some((name.to_owned(), path.contains("/user@")));
    }
    None
}

/// Schedules a service restart for `pending` restart-only settings when
/// confirmed saved and not already restarted for the same values within 10 min.
pub(crate) fn trigger_restart_for_settings(
    settings_path: &Path,
    pending: &BTreeMap<String, String>,
    restart: Option<&RestartFn>,
    delay: Duration,
) {
    if pending.is_empty() {
        return;
    }
    let names = pending.keys().cloned().collect::<Vec<_>>().join(", ");
    let Some(restart) = restart else {
        log::info!("agent settings: restart the agent to use the new {names}");
        return;
    };
    if !pending_settings_saved(settings_path, pending) {
        log::warn!(
            "agent settings: {names} could not be confirmed in {}; restart the agent after fixing the file",
            settings_path.display()
        );
        return;
    }
    let record_path = restart_record_path(settings_path);
    if restarted_for_same_settings(&record_path, pending, SystemTime::now()) {
        log::warn!(
            "agent settings: {names} still differ after a restart for them; not restarting again"
        );
        return;
    }
    if let Err(err) = record_settings_restart(&record_path, pending) {
        log::warn!("agent settings: not restarting for {names}: {err}");
        return;
    }
    log::info!("agent settings: restarting to use the new {names}");
    let restart = Arc::clone(restart);
    let _ = std::thread::Builder::new()
        .name("settings-restart".to_owned())
        .spawn(move || {
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            if let Err(err) = restart() {
                log::warn!("agent settings: restart failed: {err}; restart the agent to use the new {names}");
            }
        });
}

pub(crate) fn restart_record_path(settings_path: &Path) -> PathBuf {
    let mut os = settings_path.as_os_str().to_os_string();
    os.push(".restart");
    PathBuf::from(os)
}

pub(crate) fn pending_settings_saved(path: &Path, pending: &BTreeMap<String, String>) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let Ok(saved) = settings_file::load_raw_map(path) else {
        return false;
    };
    pending
        .iter()
        .all(|(k, v)| saved.get(k).is_some_and(|sv| sv == v))
}

pub(crate) fn restarted_for_same_settings(
    record_path: &Path,
    pending: &BTreeMap<String, String>,
    now: SystemTime,
) -> bool {
    let Ok(data) = read_bounded(record_path, MAX_RESTART_RECORD_BYTES) else {
        return false;
    };
    let Ok(record) = serde_json::from_slice::<RestartRecord>(&data) else {
        return false;
    };
    let Some(recorded_epoch) = parse_rfc3339_epoch(&record.at) else {
        return false;
    };
    let now_epoch = now
        .duration_since(UNIX_EPOCH)
        .map_or(0i64, |d| d.as_secs() as i64);
    (now_epoch - recorded_epoch) < RESTART_REPEAT_WINDOW_SECS && record.values == *pending
}

fn record_settings_restart(
    record_path: &Path,
    pending: &BTreeMap<String, String>,
) -> Result<(), String> {
    let payload = RestartRecord {
        values: pending.clone(),
        at: utc_rfc3339_now(),
    };
    let bytes = serde_json::to_vec(&payload).map_err(|err| err.to_string())?;
    fsutil::write_atomic(record_path, &bytes, fsutil::PRIVATE).map_err(|err| err.to_string())
}

/// Parses an RFC3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.frac](Z|+HH:MM|-HH:MM)`)
/// into Unix seconds.
pub(crate) fn parse_rfc3339_epoch(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 20 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    if s.as_bytes().get(4) != Some(&b'-') {
        return None;
    }
    let month: u32 = s.get(5..7)?.parse().ok()?;
    if s.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let day: u32 = s.get(8..10)?.parse().ok()?;
    if !matches!(s.as_bytes().get(10), Some(b'T' | b't' | b' ')) {
        return None;
    }
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    if s.as_bytes().get(13) != Some(&b':') {
        return None;
    }
    let minute: i64 = s.get(14..16)?.parse().ok()?;
    if s.as_bytes().get(16) != Some(&b':') {
        return None;
    }
    let second: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rest = &after_dot[digits..];
    }
    let offset_secs: i64 = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() == 6 && matches!(rest.as_bytes()[0], b'+' | b'-') {
        let sign = if rest.as_bytes()[0] == b'+' { 1 } else { -1 };
        if rest.as_bytes()[3] != b':' {
            return None;
        }
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = rest.get(4..6)?.parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs)
}

/// Howard Hinnant's civil-to-days algorithm (inverse of `civil_from_days`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
