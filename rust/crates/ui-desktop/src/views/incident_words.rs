//! Incidents in words: how one stands, and each line of its timeline.

use labtether_client_core::endpoints::AuditEventSummary;
use labtether_ui_state::incidents::{IncidentEvent, IncidentRecord, is_resolved};
use labtether_ui_state::{AlertSummary, DesktopState};

use super::Ui;
use super::alerts::alert_text;
use super::audit_words::{Words, actor, say, sentence};
use super::parts::DOT;
use crate::hub_map;

/// "Open since 21:12" or "Resolved 22:05".
pub(super) fn standing(ui: &Ui, incident: &IncidentRecord) -> String {
    match incident.resolved_unix.filter(|_| is_resolved(incident)) {
        Some(unix) => format!("Resolved {}", ui.clock.short(unix)),
        None => ui.clock.since("Open", Some(incident.opened_unix)),
    }
}

/// "nas01, nas02 · alice", for a row that already says how severe it is.
pub(super) fn detail(ui: &Ui, incident: &IncidentRecord) -> Option<String> {
    let devices = match device_names(ui.state, &incident.device_ids) {
        Some(names) => names,
        None => format!("{} devices", incident.device_ids.len()),
    };
    let owner = match incident.assignee.as_str() {
        "" => String::new(),
        name => actor(ui.state, name),
    };
    let parts = [devices, owner].into_iter().filter(|part| !part.is_empty());
    let words = parts.collect::<Vec<_>>().join(DOT);
    (!words.is_empty()).then_some(words)
}

/// "nas01, nas02", or `None` when they are too many to name.
pub(super) fn device_names(state: &DesktopState, ids: &[String]) -> Option<String> {
    const NAMED: usize = 3;
    let names = ids.iter().map(|id| state.device_name(id));
    (ids.len() <= NAMED).then(|| names.collect::<Vec<_>>().join(", "))
}

/// One line of the timeline, such as "nas01: No heartbeat" or "alice restarted nas01".
pub(super) fn event(state: &DesktopState, event: &IncidentEvent) -> String {
    let who = actor(state, &event.actor);
    match event.kind.as_str() {
        "alert_opened" => {
            let alert = AlertSummary {
                asset_id: event.target.clone(),
                asset_name: event.target_name.clone(),
                summary: event.text.clone(),
                active: true,
                acknowledged: false,
                updated_unix: event.unix,
            };
            format!("{}: {}", device(state, event), alert_text(&alert))
        }
        "alert_resolved" => format!("The alert on {} ended", device(state, event)),
        "note" => format!("{who}: {}", event.text),
        "opened" => format!("{who} opened the incident"),
        "taken" => format!("{who} took the incident"),
        "released" => format!("{who} gave the incident back"),
        "resolved" => format!("{who} resolved the incident"),
        "reopened" => format!("{who} reopened the incident"),
        "reviewed" => format!("{who} wrote the review"),
        "changed" => format!("{who} changed the {}", event.text),
        _ => {
            let filled = |text: &String| (!text.is_empty()).then(|| text.clone());
            let entry = hub_map::audit_entry(AuditEventSummary {
                id: String::new(),
                kind: event.event.clone(),
                actor_id: filled(&event.actor),
                target: filled(&event.target),
                decision: filled(&event.outcome),
                summary: filled(&event.text),
                timestamp_unix: event.unix,
            });
            sentence(state, &entry)
        }
    }
}

fn device(state: &DesktopState, event: &IncidentEvent) -> String {
    match state.node(&event.target) {
        Some(_) => state.device_name(&event.target).to_owned(),
        None if event.target_name.is_empty() => event.target.clone(),
        None => event.target_name.clone(),
    }
}

/// What the audit log says about incidents.
pub(super) fn of_audit(event: &str) -> Option<Words> {
    Some(match event {
        "incident.create" => say("opened the incident {}", "open the incident {}", ""),
        "incident.update" => say("changed the incident {}", "change the incident {}", ""),
        "incident.take" => say("took the incident {}", "take the incident {}", ""),
        "incident.release" => say("gave back the incident {}", "give back the incident {}", ""),
        "incident.resolve" => say("resolved the incident {}", "resolve the incident {}", ""),
        "incident.reopen" => say("reopened the incident {}", "reopen the incident {}", ""),
        "incident.note" => say(
            "added a note to the incident {}",
            "add a note to the incident {}",
            "",
        ),
        "incident.review" => say(
            "wrote the review of the incident {}",
            "write the review of the incident {}",
            "",
        ),
        _ => return None,
    })
}
