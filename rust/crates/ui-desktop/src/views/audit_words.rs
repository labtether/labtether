//! The audit log in sentences: "alice restarted nas01", not "power.reboot node-7f by usr_1".

use labtether_ui_state::{AuditLogItem, AuditOutcome, DesktopState};

use super::file_words;
use super::words::event_words;
use super::{
    audit_connections, audit_docker, audit_records, audit_sign_in, audit_updates, incident_words,
    recording_words,
};

/// The actor that the Hub writes for its own API token.
const HUB_TOKEN: &str = "api-token";
/// Docker's short form of a container ID.
const SHORT_ID: usize = 12;

/// One line of the audit log.
pub(super) fn sentence(state: &DesktopState, entry: &AuditLogItem) -> String {
    let who = actor(state, &entry.actor);
    if let Some(words) = file_words::sentence(&who, state.device_name(&entry.target), entry) {
        return words;
    }
    let target = target(state, entry);
    let about_a_sign_in = audit_sign_in::sentence(entry, &who);
    if let Some(words) = about_a_sign_in.or_else(|| whole_sentence(entry, &who, &target)) {
        return words;
    }
    let Some(Words { did, tried, thing }) = words(entry) else {
        // The Hub adds events over time. Its own words are better than none.
        let mut line = event_words(&entry.event);
        if !target.is_empty() {
            line = format!("{line}: {target}");
        }
        return if entry.actor.is_empty() {
            line
        } else {
            format!("{line}, by {who}")
        };
    };
    let target = if target.is_empty() { thing } else { &target };
    match entry.outcome {
        Some(AuditOutcome::Denied | AuditOutcome::Failed) => {
            format!("{who} could not {}", tried.replace("{}", target))
        }
        Some(AuditOutcome::Allowed) | None => format!("{who} {}", did.replace("{}", target)),
    }
}

fn whole_sentence(entry: &AuditLogItem, who: &str, target: &str) -> Option<String> {
    let summary = entry.summary.trim();
    let target = |other: &str| if target.is_empty() { other } else { target }.to_owned();
    Some(match entry.event.as_str() {
        "auth.login.blocked" => format!(
            "Too many wrong passwords for {}",
            target("a name that does not exist")
        ),
        "auth.token.blocked" => {
            format!("Too many wrong tokens from {}", target("one address"))
        }
        "agent.enrolled" => format!("{} joined", target("A device")),
        "agent.moved_to_credential" => format!("{} got access of its own", target("A device")),
        "alert.opened" => format!("Alert opened on {}", target("a device")),
        "alert.resolved" => format!("Alert resolved on {}", target("a device")),
        // Otherwise the person closed the tab or left the shell.
        "terminal.close" if !["Closed in the app.", "The shell ended."].contains(&summary) => {
            let device = target("a device");
            format!("The terminal of {who} on {device} ended. {summary}")
        }
        _ => return None,
    })
}

/// `{}` is the target, or `thing` when its name is gone.
pub(super) struct Words {
    did: &'static str,
    /// Follows "could not".
    tried: &'static str,
    thing: &'static str,
}

pub(super) const fn say(did: &'static str, tried: &'static str, thing: &'static str) -> Words {
    Words { did, tried, thing }
}

fn words(entry: &AuditLogItem) -> Option<Words> {
    if let Some(words) = recording_words::of_audit(entry) {
        return Some(words);
    }
    let is_silence = entry.summary == "Alerts silenced";
    Some(match entry.event.as_str() {
        "alert.ack" | "alert.acknowledged" => say(
            "acknowledged the alert on {}",
            "acknowledge the alert on {}",
            "a device",
        ),
        "alert.silence.created" => say("silenced alerts for {}", "silence alerts for {}", "a rule"),
        "alert.silence.ended" => say(
            "ended the silence of {}",
            "end the silence of {}",
            "an alert rule",
        ),
        "alert.rule.created" => say("added the alert rule {}", "add the alert rule {}", ""),
        "alert.rule.deleted" => say("deleted the alert rule {}", "delete the alert rule {}", ""),
        "power.reboot.asked" => say("asked {} to restart", "ask {} to restart", "a device"),
        "power.shutdown.asked" => say("asked {} to shut down", "ask {} to shut down", "a device"),
        "power.wake.asked" => say("asked to wake {}", "ask to wake {}", "a device"),
        "power.reboot" => say("restarted {}", "restart {}", "a device"),
        "power.shutdown" => say("shut down {}", "shut down {}", "a device"),
        // Nothing answers a wake-up packet.
        "power.wake" => say("sent Wake-on-LAN to {}", "wake {}", "a device"),
        "container.start" | "service.start" => say("started {}", "start {}", thing(entry)),
        "container.stop" | "service.stop" => say("stopped {}", "stop {}", thing(entry)),
        "container.restart" | "service.restart" => say("restarted {}", "restart {}", thing(entry)),
        "process.kill" => say("stopped {}", "stop {}", "a process"),
        "packages.install" => say("installed {}", "install {}", "packages"),
        "packages.update" => say("updated {}", "update {}", "packages"),
        "remote_view.open" => say(
            "opened the screen of {}",
            "open the screen of {}",
            "a device",
        ),
        "remote_view.close" => say(
            "closed the screen of {}",
            "close the screen of {}",
            "a device",
        ),
        "terminal.open" => say(
            "opened a terminal on {}",
            "open a terminal on {}",
            "a device",
        ),
        "terminal.close" => say(
            "closed the terminal on {}",
            "close the terminal on {}",
            "a device",
        ),
        "device.command" => say("ran {}", "run {}", "a command"),
        "group.create" => say("created the group {}", "create the group {}", ""),
        "group.update" => say("changed the group {}", "change the group {}", ""),
        "group.delete" => say("deleted the group {}", "delete the group {}", ""),
        "maintenance.start" if is_silence => {
            say("silenced alerts for {}", "silence alerts for {}", "a group")
        }
        "maintenance.end" if is_silence => say(
            "ended the silence of {}",
            "end the silence of {}",
            "a group",
        ),
        "maintenance.start" => say(
            "started maintenance on {}",
            "start maintenance on {}",
            "a group",
        ),
        "maintenance.end" => say(
            "ended maintenance on {}",
            "end maintenance on {}",
            "a group",
        ),
        "action.create" => say("created the action {}", "create the action {}", ""),
        "action.run" => say("ran {}", "run {}", "an action"),
        "action.delete" => say("deleted the action {}", "delete the action {}", ""),
        "schedule.create" => say("created the schedule {}", "create the schedule {}", ""),
        "schedule.run" => say("ran {}", "run {}", "a schedule"),
        "schedule.enable" => say("turned on the schedule {}", "turn on the schedule {}", ""),
        "schedule.disable" => say("turned off the schedule {}", "turn off the schedule {}", ""),
        "schedule.delete" => say("deleted the schedule {}", "delete the schedule {}", ""),
        "webhook.create" => say("created the webhook {}", "create the webhook {}", ""),
        "webhook.enable" => say("turned on the webhook {}", "turn on the webhook {}", ""),
        "webhook.disable" => say("turned off the webhook {}", "turn off the webhook {}", ""),
        "webhook.test" => say("sent a test to {}", "send a test to {}", "a webhook"),
        "webhook.delete" => say("deleted the webhook {}", "delete the webhook {}", ""),
        "notification.create" => say("added the channel {}", "add the channel {}", ""),
        "notification.update" => say("changed the channel {}", "change the channel {}", ""),
        "notification.enable" => say("turned on the channel {}", "turn on the channel {}", ""),
        "notification.disable" => say("turned off the channel {}", "turn off the channel {}", ""),
        "notification.delete" => say("deleted the channel {}", "delete the channel {}", ""),
        "notification.test" => say("sent a test to {}", "send a test to {}", "a channel"),
        "notification.phone.add" => say("signed up an iPhone", "sign up an iPhone", ""),
        "notification.phone.delete" => say("signed out an iPhone", "sign out an iPhone", ""),
        "docker.host.added" => say("added the Docker host {}", "add the Docker host {}", ""),
        "docker.host.removed" => say(
            "removed the Docker host {}",
            "remove the Docker host {}",
            "",
        ),
        "auth.owner.created" => say("created the owner {}", "create the owner {}", ""),
        "auth.user.created" => say("added the user {}", "add the user {}", ""),
        "auth.user.enabled" => say("enabled the user {}", "enable the user {}", ""),
        "auth.user.disabled" => say("disabled the user {}", "disable the user {}", ""),
        "auth.login" => say("signed in", "sign in as {}", "an unknown user"),
        "api_key.created" => say("created the API key {}", "create the API key {}", ""),
        "api_key.deleted" => say("revoked the API key {}", "revoke the API key {}", ""),
        "enrollment.token.created" => say("created a token: {}", "create a token: {}", "no name"),
        "enrollment.token.revoked" => say("revoked a token: {}", "revoke a token: {}", "no name"),
        "agent.cert.revoked" => say(
            "revoked the certificate of {}",
            "revoke the certificate of {}",
            "a device",
        ),
        "agent.credential.revoked" => say(
            "revoked the access of {}",
            "revoke the access of {}",
            "a device",
        ),
        event if event.starts_with("incident.") => return incident_words::of_audit(event),
        "backup.restore" => say("restored a backup", "restore a backup", ""),
        "setting.update" => say("changed the setting {}", "change the setting {}", ""),
        event => {
            return audit_records::words(event)
                .or_else(|| audit_connections::words(event))
                .or_else(|| audit_sign_in::words(event))
                .or_else(|| audit_updates::words(event))
                .or_else(|| audit_docker::words(event));
        }
    })
}

fn thing(entry: &AuditLogItem) -> &'static str {
    if entry.event.starts_with("container") {
        "a container"
    } else {
        "a service"
    }
}

pub(super) fn actor(state: &DesktopState, id: &str) -> String {
    match id {
        "" | "system" => "The Hub".to_owned(),
        HUB_TOKEN => "The Hub API token".to_owned(),
        "unknown" => "Somebody".to_owned(),
        _ => match id.strip_prefix("schedule ") {
            Some(name) => format!("The schedule {name}"),
            None => {
                let user = state.admin.users.iter().find(|user| user.id == id);
                user.map_or_else(|| state.device_name(id), |user| &user.username)
                    .to_owned()
            }
        },
    }
}

/// What an entry is about, by name. Empty when only an ID is left of it.
fn target(state: &DesktopState, entry: &AuditLogItem) -> String {
    let id = entry.target.as_str();
    let device = || state.device_name(id).to_owned();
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
        event if event.starts_with("container.") => container(state, id),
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

/// "nginx on docker01". The Hub may write the ID of the container instead of its name.
fn container(state: &DesktopState, target: &str) -> String {
    let Some((id, host)) = target.split_once(" on ") else {
        return target.to_owned();
    };
    let looks_like_an_id = id.len() >= SHORT_ID && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !looks_like_an_id {
        return target.to_owned();
    }
    let mut containers = state.infra.containers.iter();
    let known = containers.find(|it| it.id.starts_with(id) || id.starts_with(&*it.id));
    let name = known.map_or("a container", |container| &*container.name);
    format!("{name} on {host}")
}

#[cfg(test)]
mod tests {
    use labtether_ui_state::{ActionItem, NodeSummary, UserItem};

    use super::*;

    fn entry(event: &str, target: &str, outcome: AuditOutcome, summary: &str) -> AuditLogItem {
        AuditLogItem {
            id: "audit-1".to_owned(),
            timestamp_unix: 1,
            actor: "usr_1".to_owned(),
            event: event.to_owned(),
            target: target.to_owned(),
            outcome: Some(outcome),
            summary: summary.to_owned(),
        }
    }

    /// Risk: the audit log shows internal IDs, so nobody can tell who did what to which device,
    /// or it says that something happened that the Hub refused.
    #[test]
    fn a_line_names_the_person_and_the_target_and_says_what_failed() {
        use AuditOutcome::{Allowed, Denied, Failed};
        let mut state = DesktopState::default();
        state.set_nodes(vec![NodeSummary {
            asset_id: "node-7f".to_owned(),
            name: "nas01".to_owned(),
            status: "online".to_owned(),
            platform: "linux".to_owned(),
            capabilities: Vec::new(),
            last_seen_unix: 1,
        }]);
        state.admin.set_users(vec![UserItem {
            id: "usr_1".to_owned(),
            username: "alice".to_owned(),
            ..UserItem::default()
        }]);
        state.automation.set_actions(vec![ActionItem {
            id: "act-5".to_owned(),
            name: "Check disks".to_owned(),
            ..ActionItem::default()
        }]);
        // The action act-9 is gone. Only the log still knows its name.
        state
            .admin
            .set_audit_logs(vec![entry("action.delete", "act-9", Allowed, "Old job")]);

        for (event, target, outcome, summary, line) in [
            (
                "power.reboot",
                "node-7f",
                Allowed,
                "",
                "alice restarted nas01",
            ),
            (
                "power.reboot",
                "node-7f",
                Failed,
                "",
                "alice could not restart nas01",
            ),
            (
                "api_key.deleted",
                "key_d146",
                Allowed,
                "Backup",
                "alice revoked the API key Backup",
            ),
            ("action.run", "act-5", Allowed, "", "alice ran Check disks"),
            (
                "action.run",
                "act-5",
                Failed,
                "exit 1",
                "alice could not run Check disks",
            ),
            ("action.run", "act-9", Allowed, "", "alice ran Old job"),
            ("action.run", "act-4", Allowed, "", "alice ran an action"),
            (
                "container.stop",
                "nginx on docker01",
                Allowed,
                "",
                "alice stopped nginx on docker01",
            ),
            (
                "container.stop",
                "bbbbbbbbbbbbbbbb on docker01",
                Failed,
                "no",
                "alice could not stop a container on docker01",
            ),
            (
                "service.restart",
                "node-7f",
                Allowed,
                "restart nginx",
                "alice restarted nginx on nas01",
            ),
            (
                "terminal.close",
                "node-7f",
                Allowed,
                "The shell ended.",
                "alice closed the terminal on nas01",
            ),
            (
                "terminal.close",
                "node-7f",
                Allowed,
                "The device disconnected.",
                "The terminal of alice on nas01 ended. The device disconnected.",
            ),
            (
                "process.kill",
                "node-7f",
                Failed,
                "nas01 could not stop nginx (process 56): nas01 is not connected.",
                "alice could not stop nginx (process 56) on nas01",
            ),
            ("auth.login", "", Allowed, "", "alice signed in"),
            (
                "auth.login",
                "bob",
                Denied,
                "",
                "alice could not sign in as bob",
            ),
            (
                "disk.wiped",
                "node-7f",
                Allowed,
                "",
                "Disk wiped: nas01, by alice",
            ),
        ] {
            let entry = entry(event, target, outcome, summary);
            assert_eq!(sentence(&state, &entry), line);
        }
    }
}
