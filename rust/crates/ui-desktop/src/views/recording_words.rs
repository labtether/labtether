//! Recordings in words, on their page and in the audit log.

use std::time::Duration;

use labtether_client_core::recordings::{RecordingList, RecordingRecord};
use labtether_ui_state::forms::size_label;
use labtether_ui_state::{AuditLogItem, AuditOutcome, DesktopState};

use super::audit_words::{Words, actor, say};
use super::parts::DOT;

const MB: f64 = 1024.0 * 1024.0;

/// "Remote View of nas01".
pub(crate) fn title(recording: &RecordingRecord) -> String {
    let device = &recording.asset_name;
    if recording.kind == "terminal" {
        format!("Terminal on {device}")
    } else {
        format!("Remote View of {device}")
    }
}

/// "alice · 12:40 · 3.2 MB · Stopped at the size limit".
pub(super) fn detail(state: &DesktopState, recording: &RecordingRecord) -> String {
    let who = actor(state, &recording.actor);
    let length = clock_time(Duration::from_millis(recording.duration_ms));
    let size = size(recording.bytes);
    let stopped = match recording.end.as_str() {
        "size_limit" => "Stopped at the size limit",
        "space_limit" => "Stopped because the room for recordings was full",
        "too_fast" => "Stopped because the Hub could not keep up",
        "unknown_picture" => "Stopped at a picture that cannot be recorded",
        "failed" => "Stopped because the Hub could not save it",
        "hub_stopped" => "Stopped with the Hub",
        _ => return [who, length, size].join(DOT),
    };
    [who, length, size, stopped.to_owned()].join(DOT)
}

/// "Recording is on. Kept for 30 days. 1.2 MB of 5 GB used."
pub(super) fn standing(list: &RecordingList) -> String {
    let settings = &list.settings;
    let on = if settings.enabled { "on" } else { "off" };
    let days = match settings.keep_days {
        1 => "1 day".to_owned(),
        days => format!("{days} days"),
    };
    let (used, most) = (size(list.used_bytes), size_label(settings.max_size_mb));
    format!("Recording is {on}. Kept for {days}. {used} of {most} used.")
}

fn size(bytes: u64) -> String {
    let megabytes = bytes as f64 / MB;
    if megabytes >= 1024.0 {
        format!("{:.1} GB", megabytes / 1024.0)
    } else if megabytes < 0.1 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{megabytes:.1} MB")
    }
}

/// "12:40", or "1:02:40".
pub(crate) fn clock_time(time: Duration) -> String {
    let all = time.as_secs();
    let (hours, minutes, seconds) = (all / 3_600, all / 60 % 60, all % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// What the audit log says about a recording, or about the settings of all of them.
pub(super) fn of_audit(entry: &AuditLogItem) -> Option<Words> {
    let worked = entry.outcome == Some(AuditOutcome::Allowed);
    Some(match (entry.event.as_str(), entry.target.as_str()) {
        ("recording.watch", _) => say(
            "watched a recording of {}",
            "watch a recording of {}",
            "a device",
        ),
        ("recording.delete" | "recording.expire", _) => say(
            "deleted a recording of {}",
            "delete a recording of {}",
            "a device",
        ),
        ("setting.update", "recordings.enabled") if worked && entry.summary == "on" => {
            say("turned on {}", "turn on {}", "")
        }
        ("setting.update", "recordings.enabled") if worked && entry.summary == "off" => {
            say("turned off {}", "turn off {}", "")
        }
        ("setting.update", target) if target.starts_with("recordings.") => {
            say("changed {}", "change {}", "")
        }
        _ => return None,
    })
}

/// What [`of_audit`] is about. The Hub adds when the session was, or why it deleted something.
pub(super) fn audit_target(state: &DesktopState, entry: &AuditLogItem) -> Option<String> {
    let device = state.device_name(&entry.target);
    Some(match (entry.event.as_str(), entry.target.as_str()) {
        ("recording.watch" | "recording.delete", _) => match entry.summary.rsplit_once(", ") {
            Some((_, time)) => format!("{device} from {time}"),
            None => device.to_owned(),
        },
        ("recording.expire", _) => format!("{device} {}", entry.summary),
        ("setting.update", "recordings.enabled") => "session recording".to_owned(),
        ("setting.update", "recordings.keep_days") => "how long recordings are kept".to_owned(),
        ("setting.update", "recordings.max_size_mb") => {
            "how much room recordings may use".to_owned()
        }
        _ => return None,
    })
}
