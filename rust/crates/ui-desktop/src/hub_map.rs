//! Turns the Hub's records into the rows the pages show.
//!
//! What the Hub does not send stays `None`. Nothing is guessed here.

use std::collections::HashMap;

use labtether_client_core::admin::{ApiKeySummary, EnrollmentTokenSummary, UserSummary};
use labtether_client_core::connections::ConnectionKind;
use labtether_client_core::endpoints::{
    AlertSilenceSummary, AuditEventSummary, LogEntrySummary, WhoAmIResponse,
};
use labtether_client_core::fleet_records::{GroupRecord, MaintenanceWindow};
use labtether_client_core::hub_records::{
    ContainerHostRecord, ContainerRecord, EdgeRecord, RunStep as RunStepRecord,
};
use labtether_client_core::v3_mutations::SecurityPostureDto;
use labtether_ui_state::{
    ApiKeyItem, AuditLogItem, AuditOutcome, ContainerHostItem, ContainerItem, ContainerStatus,
    DesktopState, EnrollmentTokenItem, GroupItem, GroupWindow, GroupWindowKind, LogRow, Relation,
    Rights, RunReport, RunStatus, RunStep, SecurityPosture, SignInKind, SilenceItem, Topology,
    TopologyEdge, UserItem, title_case,
};

use crate::hub_lists::FullSyncSnapshot;

/// Names for the IDs in the Hub's records.
pub(crate) struct Names {
    devices: HashMap<String, String>,
    users: HashMap<String, String>,
    actions: HashMap<String, String>,
    groups: HashMap<String, String>,
}

impl Names {
    /// Takes what just arrived first, and what the pages already have for the rest.
    pub(crate) fn new(state: &DesktopState, news: &FullSyncSnapshot) -> Self {
        fn table<'a>(
            pairs: impl Iterator<Item = (&'a String, &'a String)>,
        ) -> HashMap<String, String> {
            pairs
                .filter(|(_, name)| !name.trim().is_empty())
                .map(|(id, name)| (id.clone(), name.trim().to_owned()))
                .collect()
        }
        let nodes = state.nodes.iter();
        Self {
            devices: table(nodes.map(|node| (&node.asset_id, &node.name))),
            users: match news.users.as_new() {
                Some(users) => table(users.iter().map(|user| (&user.id, &user.username))),
                None => table(state.admin.users.iter().map(|u| (&u.id, &u.username))),
            },
            actions: match news.actions.as_new() {
                Some(actions) => table(actions.iter().map(|a| (&a.id, &a.name))),
                None => table(state.automation.actions.iter().map(|a| (&a.id, &a.name))),
            },
            groups: match news.groups.as_new() {
                Some(groups) => table(groups.iter().map(|group| (&group.id, &group.name))),
                None => table(
                    state
                        .infra
                        .groups
                        .iter()
                        .map(|group| (&group.id, &group.name)),
                ),
            },
        }
    }

    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        let table = |id: &str, name: &str| HashMap::from([(id.to_owned(), name.to_owned())]);
        Self {
            devices: table("n1", "nas01"),
            users: table("usr_1", "demo"),
            actions: table("a1", "Restart Plex"),
            groups: table("g1", "Storage"),
        }
    }

    /// The name of a device, or the ID when the Hub does not list it.
    pub(crate) fn device(&self, id: &str) -> String {
        let id = id.trim();
        self.devices.get(id).map_or(id, String::as_str).to_owned()
    }

    pub(crate) fn action(&self, id: &str) -> Option<&String> {
        self.actions.get(id)
    }

    /// Names of devices and groups.
    pub(crate) fn targets(&self, ids: &[String]) -> Vec<String> {
        ids.iter()
            .map(|id| match self.groups.get(id.trim()) {
                Some(group) => group.clone(),
                None => self.device(id),
            })
            .filter(|name| !name.is_empty())
            .collect()
    }
}

/// `None` for blank text.
pub(crate) fn filled(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|value| !value.is_empty())
}

pub(crate) fn words(raw: Option<String>) -> Option<String> {
    filled(raw.as_deref()).map(str::to_owned)
}

/// `None` for zero, which some records use for "never".
pub(crate) fn moment(unix: Option<i64>) -> Option<i64> {
    unix.filter(|&unix| unix > 0)
}

pub(crate) fn topology(edges: Vec<EdgeRecord>) -> Topology {
    Topology::new(
        edges
            .into_iter()
            .map(|dto| dto.summary)
            .map(|dto| TopologyEdge {
                id: dto.id,
                source_id: dto.source_asset_id,
                target_id: dto.target_asset_id,
                relation: Relation::parse(&dto.relationship_type),
                is_read_only: dto.origin == ConnectionKind::Proxmox.slug(),
            })
            .collect(),
    )
}

pub(crate) fn container(record: ContainerRecord, names: &Names) -> ContainerItem {
    let dto = record.summary;
    ContainerItem {
        host_name: names.device(&dto.host_asset_id),
        host_id: dto.host_asset_id,
        id: dto.id,
        name: dto.name.trim_start_matches('/').to_owned(),
        image: dto.image,
        status: ContainerStatus::parse(&dto.state),
        detail: dto.status.trim().to_owned(),
        ports: dto.ports,
        controlled_by: record.connector_id.filter(|_| record.can_control),
    }
}

pub(crate) fn container_host(dto: ContainerHostRecord) -> ContainerHostItem {
    ContainerHostItem {
        container_count: dto.reachable.then_some(dto.container_count),
        id: dto.connector_id,
        name: dto.name,
        reachable: dto.reachable,
        error: words(dto.error),
    }
}

pub(crate) fn group(dto: GroupRecord) -> GroupItem {
    GroupItem {
        windows: dto
            .maintenance_windows
            .into_iter()
            .filter_map(group_window)
            .collect(),
        id: dto.id,
        name: dto.name,
        description: dto.description.trim().to_owned(),
        member_ids: dto.asset_ids,
        version: dto.version,
    }
}

/// `None` for a window that does nothing.
fn group_window(window: MaintenanceWindow) -> Option<GroupWindow> {
    let kind = if window.block_actions || window.block_updates {
        GroupWindowKind::Maintenance
    } else if window.suppress_alerts {
        GroupWindowKind::Silence
    } else {
        return None;
    };
    Some(GroupWindow {
        id: window.id,
        kind,
        start_unix: window.start_unix,
        end_unix: window.end_unix,
    })
}

/// `None` for a silence that is not about one device.
pub(crate) fn silence(mut dto: AlertSilenceSummary) -> Option<SilenceItem> {
    Some(SilenceItem {
        asset_id: dto.matchers.remove("asset_id")?,
        id: dto.id,
        ends_unix: dto.ends_unix,
    })
}

/// How a run went that a person started here. `None` for a status this app does not know.
pub(crate) fn run_report(
    status: &str,
    steps: Vec<RunStepRecord>,
    state: &DesktopState,
    now: i64,
) -> Option<RunReport> {
    let step = |record: RunStepRecord| {
        let dto = record.result;
        RunStep {
            target: state.device_name(&dto.target).to_owned(),
            name: dto.name,
            status: dto.status.as_deref().and_then(RunStatus::parse),
            output: record.output.trim_end().to_owned(),
            error: words(dto.error),
        }
    };
    Some(RunReport {
        status: RunStatus::parse(status)?,
        at_unix: now,
        steps: steps.into_iter().map(step).collect(),
    })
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

/// The page looks up the names, because they can arrive after the audit log.
pub(crate) fn audit_entry(dto: AuditEventSummary) -> AuditLogItem {
    // The Hub writes one entry when it takes a power request and one with the result.
    let only_asked = dto.kind.starts_with("power.") && dto.decision.as_deref() == Some("allowed");
    AuditLogItem {
        outcome: dto.decision.as_deref().and_then(AuditOutcome::parse),
        id: dto.id,
        timestamp_unix: dto.timestamp_unix,
        event: if only_asked {
            format!("{}.asked", dto.kind)
        } else {
            dto.kind
        },
        actor: dto.actor_id.unwrap_or_default(),
        target: dto.target.unwrap_or_default(),
        summary: dto.summary.unwrap_or_default(),
    }
}

pub(crate) fn user(dto: UserSummary) -> UserItem {
    UserItem {
        id: dto.id,
        username: dto.username,
        role: dto.role,
        sign_in: dto.auth_provider,
        created_unix: moment(Some(dto.created_unix)),
        disabled: dto.disabled,
        no_password: !dto.can_sign_in,
        two_factor: dto.two_factor,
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
        last_used_unix: moment(dto.last_used_unix),
        scopes: dto.scopes,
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

pub(crate) fn rights(dto: &WhoAmIResponse) -> Rights {
    Rights {
        user_id: dto.user_id.clone(),
        role: dto.role.clone(),
        kind: match dto.auth_type.as_str() {
            "bearer_token" => SignInKind::HubToken,
            "session" => SignInKind::Person,
            _ => SignInKind::ApiKey,
        },
        scopes: dto.scopes.clone(),
    }
}

/// "alice (Admin)", "API key (Viewer)" or "Hub API token". `username` is the name that the
/// person signed in with, because only an admin gets the list of users.
pub(crate) fn signed_in_as(rights: &Rights, names: &Names, username: Option<&str>) -> String {
    let role = title_case(&rights.role);
    let who = match rights.kind {
        SignInKind::HubToken => return "Hub API token".to_owned(),
        SignInKind::ApiKey => "API key",
        SignInKind::Person => {
            let listed = names.users.get(rights.user_id.trim()).map(String::as_str);
            match listed.or(username) {
                Some(name) => name,
                None => return role,
            }
        }
    };
    if role.is_empty() {
        who.to_owned()
    } else {
        format!("{who} ({role})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: an entry of the audit log without a decision is shown as an approval.
    #[test]
    fn a_missing_decision_stays_missing() {
        let entry = audit_entry(AuditEventSummary {
            id: "e".into(),
            kind: "alert.ack".into(),
            actor_id: None,
            target: None,
            decision: None,
            summary: None,
            timestamp_unix: 1,
        });
        assert_eq!(entry.outcome, None);
    }

    /// Risk: a group whose alerts are silenced claims that nothing runs on it.
    #[test]
    fn a_window_says_what_it_does() {
        let kind = |suppress_alerts, block_actions| {
            let window = group_window(MaintenanceWindow {
                id: "w".into(),
                start_unix: 10,
                end_unix: 20,
                suppress_alerts,
                block_actions,
                block_updates: false,
            });
            window.map(|window| window.kind)
        };
        assert_eq!(kind(true, false), Some(GroupWindowKind::Silence));
        assert_eq!(kind(true, true), Some(GroupWindowKind::Maintenance));
        assert_eq!(kind(false, false), None);
    }
}
