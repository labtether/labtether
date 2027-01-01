//! What an entry of the audit log is about, by name.

use labtether_ui_state::{AuditLogItem, AuditOutcome, DesktopState};

use crate::views::{
    audit_connections, audit_docker, audit_records, audit_sign_in, recording_words,
};

/// Empty when only an ID is left of it.
pub(super) fn target(state: &DesktopState, entry: &AuditLogItem) -> String {
    let id = entry.target.as_str();
    let device = || match state.node(id) {
        Some(_) => state.device_name(id).to_owned(),
        // A removed device keeps its name in the entry about that.
        None => named_elsewhere(state, id).unwrap_or_else(|| id.to_owned()),
    };
    if let Some(target) = recording_words::audit_target(state, entry) {
        return target;
    }
    // On a failure the summary is the reason, such as "nas01 could not stop nginx: ...".
    let asked = if entry.outcome == Some(AuditOutcome::Allowed) {
        Some(entry.summary.as_str())
    } else {
        let reason = entry.summary.split_once(" could not ");
        reason.and_then(|(_, rest)| Some(rest.split_once(": ")?.0))
    };
    let summary = |prefix: &str| {
        let rest = asked?.strip_prefix(prefix)?.trim();
        (!rest.is_empty()).then(|| rest.to_owned())
    };
    let on_device = |what: Option<String>, other: &str| {
        format!("{} on {}", what.as_deref().unwrap_or(other), device())
    };
    match entry.event.as_str() {
        "service.start" => on_device(summary("start "), "a service"),
        "service.stop" => on_device(summary("stop "), "a service"),
        "service.restart" => on_device(summary("restart "), "a service"),
        "process.kill" => on_device(summary("stop "), "a process"),
        "packages.install" => on_device(summary("install "), "packages"),
        "packages.update" => on_device(summary("update "), "packages"),
        "device.command" => {
            let command = Some(entry.summary.trim());
            // These are the Hub's own codes for what the agent does.
            let command = command.filter(|it| !it.is_empty() && !it.starts_with("sysop."));
            on_device(command.map(str::to_owned), "a command")
        }
        event if event.starts_with("container.") => audit_docker::container(state, id),
        event if audit_connections::words(event).is_some() => id.to_owned(),
        event if audit_records::words(event).is_some() => {
            audit_records::target(state, entry).unwrap_or_default()
        }
        event if event.starts_with("image.") || event.starts_with("stack.") => id.to_owned(),
        "setting.update" => id.replace(['.', '_'], " "),
        "agent.update.start"
        | "agent.update.stop"
        | "docker.host.added"
        | "docker.host.removed"
        | "auth.login"
        | "auth.login.blocked"
        | "auth.token.blocked" => id.to_owned(),
        event if audit_sign_in::names_its_user(event) => entry.summary.clone(),
        // The Hub stores its own name here.
        "backup.restore" => String::new(),
        "notification.phone.add" | "notification.phone.delete" => String::new(),
        "alert.silence.created" | "alert.silence.ended" => match state.node(id) {
            Some(_) => device(),
            None => named_elsewhere(state, id).unwrap_or_default(),
        },
        event if names_its_target(event) => entry.summary.trim().to_owned(),
        event if event.starts_with("incident.") => entry.summary.trim().to_owned(),
        "group.update" | "maintenance.start" | "maintenance.end" | "action.run"
        | "schedule.run" | "webhook.test" | "notification.test" | "update_plan.run" => {
            let (infra, jobs) = (&state.infra, &state.automation);
            let mut groups = infra.groups.iter().map(|it| (&it.id, &it.name));
            let mut actions = jobs.actions.iter().map(|it| (&it.id, &it.name));
            let mut schedules = jobs.schedules.iter().map(|it| (&it.id, &it.name));
            let mut webhooks = jobs.webhooks.iter().map(|it| (&it.id, &it.name));
            let channels = state.channels.iter().flat_map(|it| &it.channels);
            let mut channels = channels.map(|it| (&it.id, &it.name));
            let is_it = |(known, _): &(&String, &String)| *known == id;
            groups
                .find(is_it)
                .or_else(|| actions.find(is_it))
                .or_else(|| schedules.find(is_it))
                .or_else(|| webhooks.find(is_it))
                .or_else(|| channels.find(is_it))
                .map(|(_, name)| name.clone())
                .or_else(|| named_elsewhere(state, id))
                .unwrap_or_default()
        }
        _ => device(),
    }
}

/// Whether the summary of an event is the name of its target.
fn names_its_target(event: &str) -> bool {
    matches!(
        event,
        "alert.rule.created"
            | "alert.rule.deleted"
            | "device.remove"
            | "group.create"
            | "group.delete"
            | "action.create"
            | "action.delete"
            | "schedule.create"
            | "schedule.enable"
            | "schedule.disable"
            | "schedule.delete"
            | "webhook.create"
            | "webhook.enable"
            | "webhook.disable"
            | "webhook.delete"
            | "notification.create"
            | "notification.update"
            | "notification.enable"
            | "notification.disable"
            | "notification.delete"
            | "auth.owner.created"
            | "auth.user.created"
            | "auth.user.enabled"
            | "auth.user.disabled"
            | "api_key.created"
            | "api_key.deleted"
            | "enrollment.token.created"
            | "enrollment.token.revoked"
            | "rollout.create"
            | "rollout.advance"
            | "update_plan.create"
            | "update_plan.approve"
            | "update_plan.cancel"
            | "update_plan.delete"
    )
}

/// The name that another entry gives for this ID, such as the one about its creation or deletion.
fn named_elsewhere(state: &DesktopState, id: &str) -> Option<String> {
    let mut entries = state.admin.audit_logs.iter();
    let entry = entries.find(|entry| entry.target == id && names_its_target(&entry.event))?;
    Some(entry.summary.trim().to_owned()).filter(|name| !name.is_empty())
}
