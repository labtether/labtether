//! Turns the Hub's records into the rows the pages show.
//!
//! What the Hub does not send stays `None`. Nothing is guessed here.

use std::collections::HashMap;

use labtether_client_core::NodeSummary;
use labtether_client_core::admin::{ApiKeySummary, EnrollmentTokenSummary, UserSummary};
use labtether_client_core::endpoints::{
    AuditEventSummary, ContainerSummary, HealthCheckSummary, LogEntrySummary, ServiceSummary,
    TopologyEdgeSummary, WebhookSummary, WhoAmIResponse,
};
use labtether_client_core::fleet_records::{ActionRecord, GroupRecord, ScheduleRecord};
use labtether_client_core::v3_mutations::SecurityPostureDto;
use labtether_ui_state::{
    ActionItem, ApiKeyItem, AuditLogItem, AuditOutcome, ContainerItem, ContainerStatus,
    EnrollmentTokenItem, GroupItem, HealthCheckItem, HealthStatus, LogRow, Relation, RunStatus,
    ScheduleItem, SecurityPosture, ServiceItem, Topology, TopologyEdge, UserItem, WebhookItem,
    title_case,
};

/// Names for the IDs in the Hub's records.
pub(crate) struct Names {
    devices: HashMap<String, String>,
    users: HashMap<String, String>,
    actions: HashMap<String, String>,
}

impl Names {
    pub(crate) fn new(
        nodes: &[NodeSummary],
        users: &[UserSummary],
        actions: &[ActionRecord],
    ) -> Self {
        let table = |pairs: Vec<(&String, &String)>| {
            pairs
                .into_iter()
                .filter(|(_, name)| !name.trim().is_empty())
                .map(|(id, name)| (id.clone(), name.trim().to_owned()))
                .collect()
        };
        Self {
            devices: table(nodes.iter().map(|n| (&n.asset_id, &n.name)).collect()),
            users: table(users.iter().map(|u| (&u.id, &u.username)).collect()),
            actions: table(actions.iter().map(|a| (&a.id, &a.name)).collect()),
        }
    }

    /// The name of a device, or the ID when the Hub does not list it.
    fn device(&self, id: &str) -> String {
        let id = id.trim();
        self.devices.get(id).map_or(id, String::as_str).to_owned()
    }

    fn user(&self, id: &str) -> String {
        let id = id.trim();
        self.users.get(id).map_or(id, String::as_str).to_owned()
    }

    fn devices(&self, ids: &[String]) -> Vec<String> {
        ids.iter()
            .map(|id| self.device(id))
            .filter(|name| !name.is_empty())
            .collect()
    }
}

/// `None` for blank text.
fn filled(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|value| !value.is_empty())
}

/// `None` for zero, which some records use for "never".
fn moment(unix: Option<i64>) -> Option<i64> {
    unix.filter(|&unix| unix > 0)
}

pub(crate) fn topology(edges: Vec<TopologyEdgeSummary>) -> Topology {
    Topology::new(
        edges
            .into_iter()
            .map(|dto| TopologyEdge {
                source_id: dto.source_asset_id,
                target_id: dto.target_asset_id,
                relation: Relation::parse(&dto.relationship_type),
            })
            .collect(),
    )
}

pub(crate) fn service(dto: ServiceSummary, names: &Names) -> ServiceItem {
    ServiceItem {
        url: filled(dto.url.as_deref()).map(str::to_owned),
        status: HealthStatus::parse(&dto.status),
        host_name: names.device(&dto.host_asset_id),
        host_id: dto.host_asset_id,
        id: dto.id,
        name: dto.name,
        category: dto.category,
    }
}

pub(crate) fn container(dto: ContainerSummary, names: &Names) -> ContainerItem {
    ContainerItem {
        host_name: names.device(&dto.host_asset_id),
        host_id: dto.host_asset_id,
        id: dto.id,
        name: dto.name.trim_start_matches('/').to_owned(),
        image: dto.image,
        status: ContainerStatus::parse(&dto.state),
        detail: dto.status.trim().to_owned(),
        ports: dto.ports,
    }
}

pub(crate) fn group(dto: GroupRecord, now: i64) -> GroupItem {
    GroupItem {
        maintenance_until_unix: dto
            .maintenance_windows
            .iter()
            .filter(|window| window.start_unix <= now && now < window.end_unix)
            .map(|window| window.end_unix)
            .max(),
        id: dto.id,
        name: dto.name,
        description: dto.description.trim().to_owned(),
        member_ids: dto.asset_ids,
    }
}

pub(crate) fn action(dto: ActionRecord, names: &Names) -> ActionItem {
    ActionItem {
        targets: names.devices(&dto.targets),
        id: dto.id,
        name: dto.name,
        step_count: dto.step_count,
        last_run_unix: moment(dto.last_run_unix),
        last_run_status: dto.last_run_status.as_deref().and_then(RunStatus::parse),
    }
}

pub(crate) fn schedule(dto: ScheduleRecord, names: &Names) -> ScheduleItem {
    let action = filled(dto.action_id.as_deref()).and_then(|id| names.actions.get(id));
    ScheduleItem {
        targets: names.devices(&dto.targets),
        job: action
            .cloned()
            .or_else(|| filled(Some(&dto.command)).map(str::to_owned)),
        id: dto.id,
        name: dto.name,
        cron: dto.cron_expr.trim().to_owned(),
        enabled: dto.enabled,
        next_run_unix: moment(dto.next_run_unix).filter(|_| dto.enabled),
        last_run_unix: moment(dto.last_run_unix),
        last_run_status: dto.last_run_status.as_deref().and_then(RunStatus::parse),
    }
}

pub(crate) fn webhook(dto: WebhookSummary) -> WebhookItem {
    WebhookItem {
        id: dto.id,
        name: dto.name,
        url: dto.url,
        events: dto.events,
        enabled: dto.enabled,
    }
}

pub(crate) fn health_check(dto: HealthCheckSummary) -> HealthCheckItem {
    HealthCheckItem {
        status: if dto.enabled {
            HealthStatus::parse(dto.last_status.as_deref().unwrap_or_default())
        } else {
            HealthStatus::Off
        },
        id: dto.id,
        name: dto.name,
        target: dto.target,
        last_checked_unix: moment(dto.last_run_unix),
    }
}

pub(crate) fn log_row(dto: LogEntrySummary, names: &Names) -> LogRow {
    LogRow {
        asset_name: names.device(&dto.asset_id),
        asset_id: dto.asset_id,
        id: dto.id,
        source: dto.source,
        level: dto.level,
        message: dto.message,
        recorded_unix: dto.timestamp_unix,
    }
}

pub(crate) fn audit_entry(dto: AuditEventSummary, names: &Names) -> AuditLogItem {
    AuditLogItem {
        actor: names.user(dto.actor_id.as_deref().unwrap_or_default()),
        target: names.device(dto.target.as_deref().unwrap_or_default()),
        outcome: dto.decision.as_deref().and_then(AuditOutcome::parse),
        id: dto.id,
        timestamp_unix: dto.timestamp_unix,
        event: dto.kind,
    }
}

pub(crate) fn user(dto: UserSummary) -> UserItem {
    UserItem {
        id: dto.id,
        username: dto.username,
        role: dto.role,
        sign_in: dto.auth_provider,
        created_unix: moment(Some(dto.created_unix)),
    }
}

pub(crate) fn api_key(dto: ApiKeySummary) -> ApiKeyItem {
    ApiKeyItem {
        id: dto.id,
        name: dto.name,
        role: dto.role,
        created_unix: moment(Some(dto.created_unix)),
        expires_unix: moment(dto.expires_unix),
        revoked: dto.revoked,
    }
}

pub(crate) fn enrollment_token(dto: EnrollmentTokenSummary, names: &Names) -> EnrollmentTokenItem {
    EnrollmentTokenItem {
        used_by: filled(dto.used_by_asset_id.as_deref()).map(|id| names.device(id)),
        id: dto.id,
        label: dto.label,
        expires_unix: dto.expires_unix,
        used_unix: moment(dto.used_unix),
        revoked: dto.revoked,
    }
}

pub(crate) fn posture(dto: SecurityPostureDto) -> SecurityPosture {
    SecurityPosture {
        pq_tls_enabled: dto.pq_tls_enabled,
        strict_pq_enforced: dto.strict_pq_enforced,
        key_exchange_group: dto.key_exchange_group,
        at_rest_cipher: dto.at_rest_cipher,
    }
}

/// "demo (Admin)".
pub(crate) fn signed_in_as(dto: &WhoAmIResponse, names: &Names) -> Option<String> {
    let name = names.user(filled(Some(&dto.user_id))?);
    Some(match title_case(&dto.role) {
        role if role.is_empty() => name,
        role => format!("{name} ({role})"),
    })
}

#[cfg(test)]
mod tests {
    use labtether_client_core::fleet_records::MaintenanceWindow;

    use super::*;

    fn names() -> Names {
        Names {
            devices: HashMap::from([("n1".into(), "nas01".into())]),
            users: HashMap::from([("usr_1".into(), "demo".into())]),
            actions: HashMap::from([("a1".into(), "Restart Plex".into())]),
        }
    }

    /// Risk: a value the Hub did not send turns into a made-up result, such as a check that is
    /// off shown as an outage, or an unread decision shown as an approval.
    #[test]
    fn missing_values_stay_missing() {
        let check = |enabled, last_status: Option<&str>| {
            health_check(HealthCheckSummary {
                id: "h".into(),
                name: "Router".into(),
                check_type: "http".into(),
                target: "192.0.2.1".into(),
                interval_seconds: 60,
                enabled,
                last_status: last_status.map(Into::into),
                last_run_unix: Some(0),
            })
        };
        assert_eq!(check(true, None).status, HealthStatus::Unknown);
        assert_eq!(check(false, Some("down")).status, HealthStatus::Off);
        assert_eq!(check(true, Some("down")).status, HealthStatus::Down);
        assert_eq!(check(true, Some("up")).last_checked_unix, None);

        let entry = audit_entry(
            AuditEventSummary {
                id: "e".into(),
                kind: "alert.ack".into(),
                actor_id: Some("usr_1".into()),
                target: Some("n1".into()),
                decision: None,
                timestamp_unix: 1,
            },
            &names(),
        );
        assert_eq!(
            (entry.actor.as_str(), entry.target.as_str()),
            ("demo", "nas01")
        );
        assert_eq!(entry.outcome, None);
    }

    /// Risk: a schedule shows an internal ID instead of what it runs, or a group claims to be
    /// in maintenance after the window has ended.
    #[test]
    fn records_show_names_and_only_the_open_window() {
        let item = schedule(
            ScheduleRecord {
                id: "s".into(),
                name: "Nightly".into(),
                cron_expr: "0 3 * * *".into(),
                command: "ignored".into(),
                action_id: Some("a1".into()),
                targets: vec!["n1".into(), "gone".into()],
                enabled: false,
                next_run_unix: Some(50),
                last_run_unix: None,
                last_run_status: None,
            },
            &names(),
        );
        assert_eq!(item.job.as_deref(), Some("Restart Plex"));
        assert_eq!(item.targets, ["nas01", "gone"]);
        assert_eq!(item.next_run_unix, None);

        let record = GroupRecord {
            id: "g".into(),
            name: "Storage".into(),
            description: String::new(),
            asset_ids: Vec::new(),
            maintenance_windows: vec![
                MaintenanceWindow {
                    start_unix: 10,
                    end_unix: 20,
                },
                MaintenanceWindow {
                    start_unix: 30,
                    end_unix: 40,
                },
            ],
        };
        assert_eq!(group(record.clone(), 15).maintenance_until_unix, Some(20));
        assert_eq!(group(record.clone(), 20).maintenance_until_unix, None);
        assert_eq!(group(record, 50).maintenance_until_unix, None);
    }
}
