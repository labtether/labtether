//! What the audit log says about the files of a device.

use std::borrow::Cow;

use labtether_ui_state::files::size_words;
use labtether_ui_state::{AuditLogItem, AuditOutcome};

/// "alice deleted /srv/old.log on nas01". `None` when the entry is about something else.
pub(super) fn sentence(who: &str, device: &str, entry: &AuditLogItem) -> Option<String> {
    let (did, tried, place) = match entry.event.as_str() {
        "file.view" => ("looked at", "look at", "on"),
        "file.folder.create" => ("created the folder", "create the folder", "on"),
        "file.rename" => ("moved", "move", "on"),
        "file.copy" => ("copied", "copy", "on"),
        "file.delete" => ("deleted", "delete", "on"),
        "file.download" => ("downloaded", "download", "from"),
        "file.upload" => ("uploaded", "upload", "to"),
        _ => return None,
    };
    let what = entry.summary.trim();
    let worked = matches!(entry.outcome, Some(AuditOutcome::Allowed) | None);
    Some(if worked {
        format!("{who} {did} {} {place} {device}", short_size(what))
    } else {
        // The path, and why not.
        format!("{who} could not {tried} {place} {device}: {what}")
    })
}

/// "/srv/a.iso (4700000 bytes)" becomes "/srv/a.iso (4.7 MB)".
fn short_size(what: &str) -> Cow<'_, str> {
    let size = what
        .strip_suffix(" bytes)")
        .and_then(|what| what.rsplit_once(" ("))
        .and_then(|(path, size)| Some((path, size.parse().ok()?)));
    match size {
        Some((path, size)) => format!("{path} ({})", size_words(size)).into(),
        None => what.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a delete that the device refused reads as if the file was gone.
    #[test]
    fn a_refused_change_does_not_read_as_done() {
        let entry = |outcome, summary: &str| AuditLogItem {
            id: "1".to_owned(),
            timestamp_unix: 0,
            actor: "usr_1".to_owned(),
            event: "file.delete".to_owned(),
            target: "node-7f".to_owned(),
            outcome: Some(outcome),
            summary: summary.to_owned(),
        };
        let done = entry(AuditOutcome::Allowed, "/srv/a: b.log");
        assert_eq!(
            sentence("alice", "nas01", &done).as_deref(),
            Some("alice deleted /srv/a: b.log on nas01")
        );
        let refused = entry(AuditOutcome::Failed, "/srv/a: b.log: The agent may not.");
        assert_eq!(
            sentence("alice", "nas01", &refused).as_deref(),
            Some("alice could not delete on nas01: /srv/a: b.log: The agent may not.")
        );
    }
}
