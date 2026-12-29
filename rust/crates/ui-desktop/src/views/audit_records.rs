//! The audit log about changed actions, schedules, webhooks, services, health checks, alert
//! rules and links.

use labtether_ui_state::{AuditLogItem, AuditOutcome, DesktopState};

use super::audit_words::{Words, say};

pub(super) fn words(event: &str) -> Option<Words> {
    Some(match event {
        "action.update" => say("changed the action {}", "change the action {}", ""),
        "schedule.update" => say("changed the schedule {}", "change the schedule {}", ""),
        "webhook.update" => say("changed the webhook {}", "change the webhook {}", ""),
        "alert.rule.updated" => say("changed the alert rule {}", "change the alert rule {}", ""),
        "service.create" => say("added the service {}", "add the service {}", ""),
        "service.update" => say("changed the service {}", "change the service {}", ""),
        "service.delete" => say("deleted the service {}", "delete the service {}", ""),
        "check.create" => say(
            "created the health check {}",
            "create the health check {}",
            "",
        ),
        "check.update" => say(
            "changed the health check {}",
            "change the health check {}",
            "",
        ),
        "check.delete" => say(
            "deleted the health check {}",
            "delete the health check {}",
            "",
        ),
        "topology.edge.create" => say("added the link {}", "add the link {}", "between devices"),
        "topology.edge.update" => say(
            "changed the link {}",
            "change the link {}",
            "between devices",
        ),
        "topology.edge.delete" => say(
            "deleted the link {}",
            "delete the link {}",
            "between devices",
        ),
        "console.added" => say("added the console {}", "add the console {}", ""),
        "console.changed" => say("changed the console {}", "change the console {}", ""),
        "console.removed" => say("removed the console {}", "remove the console {}", ""),
        "tailscale.serve.updated" => say(
            "updated Tailscale Serve / Funnel for {}",
            "update Tailscale Serve / Funnel for {}",
            "",
        ),
        _ => return None,
    })
}

/// The name in the summary. After a change the Hub also writes what is different.
pub(super) fn target(state: &DesktopState, entry: &AuditLogItem) -> Option<String> {
    if entry.outcome != Some(AuditOutcome::Allowed) {
        return None;
    }
    let summary = entry.summary.trim();
    if entry.event.starts_with("topology.") {
        return Some(link(state, summary));
    }
    let end = [": Changed ", ": Renamed ", ": Turned "]
        .into_iter()
        .filter_map(|mark| summary.find(mark))
        .min();
    Some(summary[..end.unwrap_or(summary.len())].to_owned())
}

/// "Plex hosted on pve01". Older entries have IDs in it, and a change says what was before.
fn link(state: &DesktopState, summary: &str) -> String {
    let now = summary.split_once(". Before: ").map_or(summary, |it| it.0);
    let parts: Vec<&str> = now.split_whitespace().collect();
    match parts.as_slice() {
        [from, relation, to] => format!(
            "{} {} {}",
            state.device_name(from),
            relation.replace('_', " "),
            state.device_name(to)
        ),
        _ => now.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the audit log shows a changed name together with the Hub's notes, or a link of an
    /// older Hub with internal words.
    #[test]
    fn a_change_shows_the_name_only() {
        let state = DesktopState::default();
        for (event, summary, name) in [
            (
                "schedule.update",
                "Night: disks: Changed the time.",
                "Night: disks",
            ),
            ("service.create", "Wiki: old", "Wiki: old"),
            (
                "topology.edge.update",
                "Plex hosted on pve01. Before: Plex depends on nas01",
                "Plex hosted on pve01",
            ),
            (
                "topology.edge.delete",
                "plex hosted_on pve01",
                "plex hosted on pve01",
            ),
        ] {
            let entry = AuditLogItem {
                id: "audit-1".to_owned(),
                timestamp_unix: 1,
                actor: "usr_1".to_owned(),
                event: event.to_owned(),
                target: "x".to_owned(),
                outcome: Some(AuditOutcome::Allowed),
                summary: summary.to_owned(),
            };
            assert_eq!(target(&state, &entry).as_deref(), Some(name));
        }
    }
}
