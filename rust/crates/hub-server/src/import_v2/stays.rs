//! Everything else in the old database, so that nothing is left out without a word.
//!
//! A part that is added later takes its tables out of [`KNOWN`] and puts them in [`DONE`].
//! A table that neither names is reported under its own name.

use serde::Deserialize;
use serde_json::Value;

use super::Plan;
use super::automation::ADD_WEBHOOK;
use super::old_hub::OldHub;
use super::people::SET_UP_SSO;
use super::report::{Section, shown};

/// Tables that the other parts read.
const DONE: &[&str] = &[
    "alert_rule_targets",
    "alert_rules",
    "alert_silences",
    "api_keys",
    "asset_edges",
    "assets",
    "audit_events",
    "group_maintenance_windows",
    "groups",
    "hub_collectors",
    "log_events",
    "metric_samples",
    "retention_settings",
    "runtime_settings",
    "saved_actions",
    "scheduled_tasks",
    "schema_migrations",
    "synthetic_checks",
    "users",
    "web_services_manual",
    "webhooks",
];

const CHANNELS: &str = "Notification channels do not move, and neither do their passwords.";
const ROUTES: &str = "In v3 each notification channel says itself which alerts it sends.";
const PHONES: &str = "Every phone signs in to the v3 Hub again.";
const INCIDENTS: &str = "Past incidents stay in 2.0. The list of incidents in v3 starts empty.";
const PASSWORDS: &str = "No connection that moves uses these sign-ins.";
const REMOTE: &str = "v3 opens terminals, files and screens through the agent on the device, and keeps no addresses or sign-ins for them.";
const TERMINAL: &str = "v3 does not have these terminal features.";
const DISCOVERY: &str = "v3 does not have these service settings.";
const GROUPS: &str = "v3 does not have these group features.";
const MAP: &str = "v3 draws the Topology page by itself.";
const HISTORY: &str = "History stays in 2.0.";
const AGENTS: &str = "The agents of 2.0 cannot connect to v3. Each v3 agent gets a key of its own.";
const REBUILT: &str = "2.0 made this for its own work, and v3 does not need it.";

/// Table, words for one line of the list, column with a name that a person gave, and why.
type Known = (
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static str,
);

const KNOWN: &[Known] = &[
    (
        "notification_channels",
        "notification channels",
        Some("name || ' = ' || type"),
        CHANNELS,
    ),
    ("alert_routes", "notification routes", Some("name"), ROUTES),
    (
        "push_devices",
        "phones that got notifications",
        None,
        PHONES,
    ),
    (
        "live_activity_push_tokens",
        "live activities on phones",
        None,
        PHONES,
    ),
    ("incidents", "incidents", Some("title"), INCIDENTS),
    ("incident_events", "incident events", None, INCIDENTS),
    ("incident_assets", "devices in incidents", None, INCIDENTS),
    (
        "incident_alert_links",
        "alerts in incidents",
        None,
        INCIDENTS,
    ),
    (
        "credential_profiles",
        "saved sign-ins",
        Some("name"),
        PASSWORDS,
    ),
    ("file_connections", "file connections", Some("name"), REMOTE),
    (
        "remote_bookmarks",
        "remote view bookmarks",
        Some("label"),
        REMOTE,
    ),
    (
        "terminal_session_bookmarks",
        "terminal bookmarks",
        Some("title"),
        REMOTE,
    ),
    (
        "asset_protocol_configs",
        "SSH, VNC and RDP settings of devices",
        None,
        REMOTE,
    ),
    (
        "asset_desktop_configs",
        "remote view settings of devices",
        None,
        REMOTE,
    ),
    (
        "asset_terminal_configs",
        "terminal settings of devices",
        None,
        REMOTE,
    ),
    (
        "ssh_known_hosts",
        "known SSH host keys",
        Some("host"),
        REMOTE,
    ),
    (
        "asset_hub_ssh_keys",
        "devices with the SSH key of the Hub",
        None,
        REMOTE,
    ),
    (
        "terminal_snippets",
        "terminal snippets",
        Some("name"),
        TERMINAL,
    ),
    (
        "terminal_preferences",
        "terminal preferences",
        None,
        TERMINAL,
    ),
    ("terminal_workspace_tabs", "terminal tabs", None, TERMINAL),
    (
        "terminal_persistent_sessions",
        "terminal sessions that were kept",
        Some("title"),
        TERMINAL,
    ),
    (
        "web_service_overrides",
        "changes to discovered services",
        None,
        DISCOVERY,
    ),
    (
        "web_service_alt_urls",
        "other addresses of services",
        None,
        DISCOVERY,
    ),
    (
        "web_service_never_group_rules",
        "rules for grouping services",
        None,
        DISCOVERY,
    ),
    (
        "web_service_url_grouping_settings",
        "settings for grouping services",
        None,
        DISCOVERY,
    ),
    ("group_profiles", "group profiles", Some("name"), GROUPS),
    (
        "group_profile_assignments",
        "groups with a profile",
        None,
        GROUPS,
    ),
    (
        "group_failover_pairs",
        "failover pairs",
        Some("name"),
        GROUPS,
    ),
    (
        "saved_log_views",
        "saved log views",
        Some("name"),
        "v3 does not have saved log views.",
    ),
    (
        "update_plans",
        "update plans",
        Some("name"),
        "The v3 app does not have update plans. A schedule can run the command.",
    ),
    (
        "asset_composites",
        "devices that were shown as one",
        None,
        "v3 shows each of them.",
    ),
    ("topology_layouts", "topology layouts", None, MAP),
    ("topology_zones", "topology zones", Some("label"), MAP),
    ("zone_members", "devices in topology zones", None, MAP),
    (
        "topology_connections",
        "lines drawn on the topology",
        None,
        MAP,
    ),
    (
        "dismissed_assets",
        "devices hidden from the topology",
        None,
        MAP,
    ),
    ("asset_link_suggestions", "suggested links", None, MAP),
    ("agent_tokens", "keys of 2.0 agents", None, AGENTS),
    (
        "enrollment_tokens",
        "enrollment tokens",
        Some("label"),
        AGENTS,
    ),
    ("retired_agent_identities", "retired agents", None, AGENTS),
    (
        "sessions",
        "open sign-ins",
        None,
        "Everybody signs in again.",
    ),
    ("alert_instances", "alerts", None, HISTORY),
    ("alert_evaluations", "checks of alert rules", None, HISTORY),
    ("notification_history", "sent notifications", None, HISTORY),
    ("action_runs", "action runs", None, HISTORY),
    ("action_run_steps", "steps of action runs", None, HISTORY),
    ("update_runs", "update runs", None, HISTORY),
    (
        "synthetic_check_results",
        "results of health checks",
        None,
        HISTORY,
    ),
    ("terminal_sessions", "terminal sessions", None, HISTORY),
    ("terminal_commands", "terminal commands", None, HISTORY),
    (
        "terminal_session_scrollback",
        "terminal output",
        None,
        HISTORY,
    ),
    ("session_recordings", "session recordings", None, HISTORY),
    ("file_transfers", "file transfers", None, HISTORY),
    (
        "maintenance_overrides",
        "exceptions made during maintenance",
        None,
        HISTORY,
    ),
    (
        "group_reliability_history",
        "reliability scores of groups",
        None,
        HISTORY,
    ),
    (
        "group_profile_drift_checks",
        "checks of group profiles",
        None,
        HISTORY,
    ),
    ("agent_identity_state", "", None, REBUILT),
    ("agent_presence", "", None, REBUILT),
    ("asset_heartbeats", "", None, REBUILT),
    ("canonical_capability_sets", "", None, REBUILT),
    ("canonical_ingest_checkpoints", "", None, REBUILT),
    ("canonical_reconciliation_results", "", None, REBUILT),
    ("canonical_resource_relationships", "", None, REBUILT),
    ("canonical_template_bindings", "", None, REBUILT),
    ("hub_metric_samples", "", None, REBUILT),
    ("job_queue", "", None, REBUILT),
    ("notification_bootstrap_markers", "", None, REBUILT),
    ("prometheus_remote_write_rejections", "", None, REBUILT),
    ("prometheus_remote_write_state", "", None, REBUILT),
    ("provider_instances", "", None, REBUILT),
    ("push_alert_digest_events", "", None, REBUILT),
    ("push_alert_digest_states", "", None, REBUILT),
    ("resource_external_refs", "", None, REBUILT),
    ("terminal_output_buffer", "", None, REBUILT),
];

#[derive(Deserialize)]
struct Name {
    name: String,
}

pub(super) async fn add(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let mut section = Section::new("Everything else");
    let tables = "SELECT tablename AS name FROM pg_tables \
                  WHERE schemaname = current_schema() ORDER BY 1";
    let tables: Vec<Name> = old.rows(tables).await?;
    let tables: Vec<String> = tables.into_iter().map(|table| table.name).collect();
    // First what people know, in the order of the list, then what only the Hub knew.
    if tables.iter().any(|table| table == "notification_channels") {
        ask_for_channels(old, &mut section).await?;
    }
    for (table, words, name, why) in KNOWN {
        if !tables.iter().any(|known| known == table) {
            continue;
        }
        let from = match *table {
            // Those of moved connections did move.
            "credential_profiles" => {
                "credential_profiles c WHERE NOT EXISTS (SELECT 1 FROM hub_collectors h \
                 WHERE h.config->>'credential_id' = c.id)"
            }
            table => table,
        };
        let count = old.count(from).await?;
        if count == 0 {
            continue;
        }
        if words.is_empty() {
            section.stays_many(count, Vec::new(), *why);
            continue;
        }
        let mut line = format!("{words}: {count}");
        if let Some(name) = name {
            let sql = format!(
                "SELECT coalesce({name}::text, '') AS name FROM {from} ORDER BY 1 LIMIT 200"
            );
            let names: Vec<Name> = old.rows(&sql).await?;
            let names = names
                .iter()
                .map(|it| shown(&it.name))
                .filter(|name| !name.is_empty());
            let names: Vec<String> = names.collect();
            if !names.is_empty() {
                line = format!("{line} ({})", names.join(", "));
            }
        }
        section.stays_many(count, vec![line], *why);
    }
    let known = |table: &str| DONE.contains(&table) || KNOWN.iter().any(|known| known.0 == table);
    for table in tables.iter().filter(|table| !known(table)) {
        if table == "system_settings" {
            add_system_settings(old, &mut section).await?;
            continue;
        }
        let count = old.count(&format!("\"{table}\"")).await?;
        let line = format!("{}: {count}", table.replace('_', " "));
        section.stays_many(
            count,
            vec![line],
            "This version does not know this part of 2.0.",
        );
    }
    plan.report.add(section);
    Ok(())
}

/// Says where each channel of 2.0 belongs in v3.
async fn ask_for_channels(old: &mut OldHub, section: &mut Section) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Channel {
        name: String,
        kind: String,
    }
    let sql = "SELECT coalesce(name, '') AS name, coalesce(lower(btrim(type)), '') AS kind \
               FROM notification_channels ORDER BY name, id";
    for channel in old.rows::<Channel>(sql).await? {
        let task = match channel.kind.as_str() {
            "webhook" => ADD_WEBHOOK,
            "apns" => "Sign in with the iPhone app, and add an iPhone channel on the Settings page",
            _ => "Add the notification channel on the Settings page",
        };
        section.to_do(task, &channel.name);
    }
    Ok(())
}

async fn add_system_settings(old: &mut OldHub, section: &mut Section) -> Result<(), String> {
    let sql =
        "SELECT key AS value FROM system_settings WHERE key <> 'encryption_key_check' ORDER BY 1";
    let keys: Vec<Value> = old.rows(sql).await?;
    let keys = keys.iter().filter_map(|row| row["value"].as_str());
    for key in keys {
        match key {
            "oidc" => {
                section.stays(
                    "settings of single sign-on",
                    "The provider needs the redirect addresses of v3.",
                );
                section.to_do(SET_UP_SSO, "");
            }
            key => section.stays(&key.replace('_', " "), "v3 does not have these settings."),
        }
    }
    Ok(())
}
