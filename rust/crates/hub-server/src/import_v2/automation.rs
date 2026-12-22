//! Saved actions, schedules and webhooks.

use std::collections::BTreeSet;

use labtether_hub_core::automation::ScheduleSpec;
use serde::Deserialize;
use serde_json::json;

use super::Plan;
use super::old_hub::{OldHub, or_empty, unix};
use super::report::{Section, shown};
use super::services::is_web_address;
use crate::data_key::DataKey;

/// Where the secrets of webhooks belong, as [`DataKey::seal`] understands it.
const WEBHOOK_SCOPE: &str = "webhook";
pub(super) const ADD_WEBHOOK: &str = "Add the webhook on the Webhooks page";
const ADD_SCHEDULE: &str = "Add the schedule on the Schedules page, with the time in UTC";
/// What a v3 Hub tells webhooks about.
const EVENTS: [&str; 4] = [
    "alert.opened",
    "alert.resolved",
    "agent.connected",
    "agent.disconnected",
];

#[derive(Deserialize)]
struct OldAction {
    id: String,
    name: String,
    description: String,
    #[serde(deserialize_with = "or_empty")]
    steps: Vec<OldStep>,
    created_by: String,
    created: i64,
}

#[derive(Deserialize)]
struct OldStep {
    #[serde(default)]
    name: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    target: String,
}

#[derive(Deserialize)]
struct OldSchedule {
    id: String,
    name: String,
    cron: String,
    command: String,
    #[serde(deserialize_with = "or_empty")]
    targets: Vec<String>,
    group: Option<String>,
    enabled: bool,
    created_by: String,
    created: i64,
    last_run: Option<i64>,
    last_status: String,
    last_error: String,
}

#[derive(Deserialize)]
struct OldWebhook {
    id: String,
    name: String,
    url: String,
    plain: String,
    sealed: String,
    #[serde(deserialize_with = "or_empty")]
    events: Vec<String>,
    enabled: bool,
    created_by: String,
    created: i64,
    last_sent: Option<i64>,
}

pub(super) async fn add(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let sql = format!(
        "SELECT id, name, coalesce(description, '') AS description, steps, created_by, \
         {} AS created FROM saved_actions ORDER BY name, id",
        unix("created_at")
    );
    let mut section = Section::new("Actions");
    let mut rows = Vec::new();
    for action in old.rows::<OldAction>(&sql).await? {
        let mut steps = Vec::new();
        let mut lost = BTreeSet::new();
        for step in &action.steps {
            match plan.devices.get(step.target.trim()) {
                Some(device) => steps.push(json!({
                    "name": step.name, "command": step.command, "target": device,
                })),
                None => {
                    lost.insert(shown(plan.device_name(&step.target)));
                }
            }
        }
        if !lost.is_empty() || steps.is_empty() {
            let lost: Vec<String> = lost.into_iter().collect();
            let why = match lost.as_slice() {
                [] => "It has no steps.".to_owned(),
                lost => format!("It runs on {}, which does not move.", lost.join(", ")),
            };
            section.again(
                &action.name,
                why,
                "Make the action again on the Actions page",
            );
            continue;
        }
        section.moves(&action.name);
        rows.push(json!({
            "id": action.id,
            "name": action.name.trim(),
            "description": action.description,
            "steps": steps,
            "created_by": plan.actor(&action.created_by),
            "created_unix": action.created,
            "updated_unix": action.created,
        }));
    }
    plan.report.add(section);
    plan.put("saved_actions", rows);
    add_schedules(old, plan).await
}

async fn add_schedules(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let sql = format!(
        "SELECT id, name, cron_expr AS cron, command, targets, group_id AS \"group\", enabled, \
         created_by, {} AS created, {} AS last_run, last_run_status AS last_status, last_error \
         FROM scheduled_tasks ORDER BY name, id",
        unix("created_at"),
        unix("last_run_at")
    );
    let mut section = Section::new("Schedules");
    let mut rows = Vec::new();
    for schedule in old.rows::<OldSchedule>(&sql).await? {
        let cron = match utc_cron(&schedule.cron, plan.now) {
            Ok(cron) => cron,
            Err(why) => {
                section.again(&schedule.name, why, ADD_SCHEDULE);
                continue;
            }
        };
        let mut targets = Vec::new();
        let mut lost = Vec::new();
        for target in &schedule.targets {
            match plan.devices.get(target.trim()) {
                Some(device) => targets.push(device.clone()),
                None => lost.push(shown(plan.device_name(target))),
            }
        }
        if let Some(group) = schedule.group.as_deref().filter(|id| !id.trim().is_empty()) {
            match plan.groups.get(group.trim()) {
                Some(group) => targets.push(group.id.clone()),
                None => lost.push("a group that no longer exists".to_owned()),
            }
        }
        if targets.is_empty() {
            section.again(&schedule.name, "None of its devices move.", ADD_SCHEDULE);
            continue;
        }
        if !lost.is_empty() {
            section.note(format!(
                "{} no longer runs on {}, which does not move.",
                shown(&schedule.name),
                lost.join(", ")
            ));
        }
        section.moves(&schedule.name);
        rows.push(json!({
            "id": schedule.id,
            "name": schedule.name.trim(),
            "spec_kind": "cron",
            "spec_value": cron,
            "command": schedule.command,
            "targets": targets,
            "enabled": schedule.enabled,
            "created_by": plan.actor(&schedule.created_by),
            "created_unix": schedule.created,
            "updated_unix": schedule.created,
            "last_run_unix": schedule.last_run,
            "last_run_status": schedule.last_status,
            "last_error": schedule.last_error,
        }));
    }
    plan.report.add(section);
    plan.put("schedules", rows);
    Ok(())
}

/// The time of a schedule as five fields in UTC, which is all that v3 knows.
fn utc_cron(given: &str, now: i64) -> Result<String, String> {
    let given = given.trim();
    let zoned = ["CRON_TZ=", "TZ="]
        .iter()
        .find_map(|start| given.strip_prefix(start));
    let cron = match zoned {
        None => given,
        Some(rest) => {
            let (zone, cron) = rest.split_once(' ').unwrap_or((rest, ""));
            if !matches!(zone, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT") {
                return Err(format!(
                    "It runs in the time zone {zone}, and v3 runs schedules in UTC."
                ));
            }
            cron.trim()
        }
    };
    let cron = match cron {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        "@yearly" | "@annually" => "0 0 1 1 *",
        cron => cron,
    };
    let cron = cron.split_whitespace().collect::<Vec<_>>().join(" ");
    match ScheduleSpec::Cron(cron.clone()).next_run_unix(now) {
        Ok(_) => Ok(cron),
        Err(_) => Err(format!("v3 cannot read its time, {cron}.")),
    }
}

pub(super) async fn add_webhooks(
    old: &mut OldHub,
    plan: &mut Plan,
    key: Option<&DataKey>,
) -> Result<(), String> {
    let sql = format!(
        "SELECT id, name, url, coalesce(secret, '') AS plain, secret_ciphertext AS sealed, \
         events, enabled, created_by, {} AS created, {} AS last_sent \
         FROM webhooks ORDER BY name, id",
        unix("created_at"),
        unix("last_triggered_at")
    );
    let mut section = Section::new("Webhooks");
    let (mut rows, mut signed) = (Vec::new(), false);
    for webhook in old.rows::<OldWebhook>(&sql).await? {
        if !is_web_address(&webhook.url) {
            section.again(
                &webhook.name,
                "Its address is not a web address that v3 can open.",
                ADD_WEBHOOK,
            );
            continue;
        }
        let secret = if webhook.sealed.trim().is_empty() {
            Some(webhook.plain)
        } else {
            old.decrypt(&webhook.id, &webhook.sealed)
        };
        let Some(secret) = secret else {
            section.again(
                &webhook.name,
                "Its secret cannot be decrypted.",
                ADD_WEBHOOK,
            );
            continue;
        };
        let known = |event: &str| event == "*" || EVENTS.contains(&event);
        // What 2.0 called this event.
        let renamed = |event: &String| match event.as_str() {
            "alert.fired" => "alert.opened".to_owned(),
            _ => event.clone(),
        };
        let given: Vec<String> = webhook.events.iter().map(renamed).collect();
        let (events, lost): (Vec<String>, Vec<String>) =
            given.into_iter().partition(|event| known(event));
        if events.is_empty() && !lost.is_empty() {
            section.stays(
                &webhook.name,
                format!("v3 does not send any of its events: {}", lost.join(", ")),
            );
            continue;
        }
        if !lost.is_empty() {
            section.note(format!(
                "{} loses events that v3 does not send: {}",
                shown(&webhook.name),
                lost.join(", ")
            ));
        }
        signed |= !secret.is_empty();
        let sealed = match key {
            Some(key) if !secret.is_empty() => {
                key.seal_text(WEBHOOK_SCOPE, &webhook.id, &secret)?
            }
            _ => String::new(),
        };
        section.moves(&webhook.name);
        rows.push(json!({
            "id": webhook.id,
            "name": webhook.name.trim(),
            "url": webhook.url.trim(),
            "secret_ciphertext": sealed,
            "events": events,
            // 2.0 could be told to refuse addresses at home. v3 sends to them.
            "allow_private": true,
            "enabled": webhook.enabled,
            "created_by": plan.actor(&webhook.created_by),
            "created_unix": webhook.created,
            "updated_unix": webhook.created,
            "last_triggered_unix": webhook.last_sent,
        }));
    }
    for row in &rows {
        let name = row["name"].as_str().unwrap_or_default();
        section.to_do("Check the program that gets the webhook", name);
    }
    if signed {
        section.note("v3 signs in the header X-LabTether-Signature, as t=time,v1=signature. Programs that check the signature of 2.0 need this change.");
    }
    if !rows.is_empty() {
        section.note("v3 sends other JSON than 2.0, and alert.fired is now alert.opened. Check the programs that receive it.");
    }
    plan.report.add(section);
    plan.put("webhooks", rows);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::utc_cron;

    /// Risk: a moved schedule runs at another time than before.
    #[test]
    fn schedules_keep_their_time_or_stay() {
        let now = 1_790_000_000;
        for (old, new) in [
            ("0 3 * * *", "0 3 * * *"),
            ("CRON_TZ=UTC 30  2 * * 0", "30 2 * * 0"),
            ("@daily", "0 0 * * *"),
        ] {
            assert_eq!(utc_cron(old, now).as_deref(), Ok(new));
        }
        let zoned = utc_cron("CRON_TZ=Europe/Berlin 0 3 * * *", now).unwrap_err();
        assert!(zoned.contains("Europe/Berlin"));
        assert!(utc_cron("61 * * * *", now).is_err());
    }
}
