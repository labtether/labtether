//! What the audit log says about the files of a device.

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
    let line = if worked {
        format!("{who} {did} {what} {place} {device}")
    } else {
        // The reason comes after the path.
        let is_reason = |at: &usize| {
            let reason = &what[at + 2..];
            reason.chars().next().is_some_and(char::is_uppercase)
        };
        let mut ends = what.match_indices(": ").map(|(at, _)| at);
        let path = ends.find(is_reason).map_or(what, |end| &what[..end]);
        format!("{who} could not {tried} {path} {place} {device}")
    };
    Some(line)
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
            Some("alice could not delete /srv/a: b.log on nas01")
        );
    }
}
