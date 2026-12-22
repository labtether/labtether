//! Every list besides devices and alerts, fetched in one go and put into `DesktopState`.

use std::time::Duration;

use labtether_client_core::admin::{ApiKeySummary, EnrollmentTokenSummary, UserSummary};
use labtether_client_core::endpoints::{
    AuditEventSummary, ContainerSummary, HealthCheckSummary, LogEntrySummary, ServiceSummary,
    TopologyEdgeSummary, WebhookSummary, WhoAmIResponse,
};
use labtether_client_core::fleet_records::{ActionRecord, GroupRecord, ScheduleRecord};
use labtether_client_core::v3_mutations::SecurityPostureDto;
use labtether_client_core::{ClientError, HubClient};
use labtether_ui_state::{DesktopState, Page};

use crate::hub_map::{self, Names};

const DEFAULT_FETCH_LIMIT: u32 = 200;

/// What the Hub answered. A list is `None` when that one request failed, so that its page can
/// say so instead of looking empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FullSyncSnapshot {
    pub groups: Option<Vec<GroupRecord>>,
    pub edges: Option<Vec<TopologyEdgeSummary>>,
    pub services: Option<Vec<ServiceSummary>>,
    pub containers: Option<Vec<ContainerSummary>>,
    pub actions: Option<Vec<ActionRecord>>,
    pub schedules: Option<Vec<ScheduleRecord>>,
    pub webhooks: Option<Vec<WebhookSummary>>,
    pub logs: Option<Vec<LogEntrySummary>>,
    pub audit: Option<Vec<AuditEventSummary>>,
    pub health_checks: Option<Vec<HealthCheckSummary>>,
    pub users: Option<Vec<UserSummary>>,
    pub api_keys: Option<Vec<ApiKeySummary>>,
    pub enrollment_tokens: Option<Vec<EnrollmentTokenSummary>>,
    pub posture: Option<SecurityPostureDto>,
    pub whoami: Option<WhoAmIResponse>,
}

/// Asks for every list at once. A request that fails or takes longer than `limit` does not hold
/// up the others.
pub async fn fetch_full_snapshot(client: &HubClient, limit: Duration) -> FullSyncSnapshot {
    let (
        groups,
        edges,
        services,
        containers,
        actions,
        schedules,
        webhooks,
        logs,
        audit,
        health_checks,
        users,
        api_keys,
        enrollment_tokens,
        posture,
        whoami,
    ) = tokio::join!(
        answer(limit, client.list_group_records()),
        answer(limit, client.list_topology_edges()),
        answer(limit, client.list_services()),
        answer(limit, client.list_containers()),
        answer(limit, client.list_action_records()),
        answer(limit, client.list_schedule_records()),
        answer(limit, client.list_webhooks()),
        answer(
            limit,
            client.list_logs(None, None, Some(DEFAULT_FETCH_LIMIT))
        ),
        answer(limit, client.list_audit_events(Some(DEFAULT_FETCH_LIMIT))),
        answer(limit, client.list_health_checks()),
        answer(limit, client.list_users()),
        answer(limit, client.list_api_keys()),
        answer(limit, client.list_enrollment_tokens()),
        answer(limit, client.get_security_posture()),
        answer(limit, client.whoami()),
    );
    FullSyncSnapshot {
        groups,
        edges,
        services,
        containers,
        actions,
        schedules,
        webhooks,
        logs,
        audit,
        health_checks,
        users,
        api_keys,
        enrollment_tokens,
        posture,
        whoami,
    }
}

async fn answer<T>(
    limit: Duration,
    request: impl Future<Output = Result<T, ClientError>>,
) -> Option<T> {
    tokio::time::timeout(limit, request).await.ok()?.ok()
}

/// Puts a snapshot into `state`. Selections, filters and paused logs stay. A list that did not
/// arrive keeps its last rows and its page goes into `failed_pages`.
pub fn apply_full_sync_snapshot(state: &mut DesktopState, snapshot: FullSyncSnapshot, now: i64) {
    let mut failed = Vec::new();
    let mut note = |page: Page, arrived: bool| {
        if !arrived {
            failed.push(page);
        }
    };
    note(Page::Groups, snapshot.groups.is_some());
    note(Page::Topology, snapshot.edges.is_some());
    note(Page::Services, snapshot.services.is_some());
    note(Page::Containers, snapshot.containers.is_some());
    note(Page::Actions, snapshot.actions.is_some());
    note(Page::Schedules, snapshot.schedules.is_some());
    note(Page::Webhooks, snapshot.webhooks.is_some());
    note(Page::Logs, snapshot.logs.is_some());
    note(Page::AuditLog, snapshot.audit.is_some());
    note(Page::Health, snapshot.health_checks.is_some());
    note(Page::Users, snapshot.users.is_some());
    note(
        Page::Security,
        snapshot.api_keys.is_some()
            && snapshot.enrollment_tokens.is_some()
            && snapshot.posture.is_some(),
    );
    state.failed_pages = failed;
    state.lists_loaded = true;

    let names = Names::new(
        &state.nodes,
        snapshot.users.as_deref().unwrap_or_default(),
        snapshot.actions.as_deref().unwrap_or_default(),
    );
    if let Some(edges) = snapshot.edges {
        state.set_topology(hub_map::topology(edges));
    }
    if let Some(services) = snapshot.services {
        state
            .infra
            .set_services(mapped(services, |dto| hub_map::service(dto, &names)));
    }
    if let Some(containers) = snapshot.containers {
        state
            .infra
            .set_containers(mapped(containers, |dto| hub_map::container(dto, &names)));
    }
    if let Some(groups) = snapshot.groups {
        state
            .infra
            .set_groups(mapped(groups, |dto| hub_map::group(dto, now)));
    }
    if let Some(logs) = snapshot.logs {
        state
            .access
            .logs
            .set_rows(mapped(logs, |dto| hub_map::log_row(dto, &names)));
    }
    if let Some(actions) = snapshot.actions {
        state
            .automation
            .set_actions(mapped(actions, |dto| hub_map::action(dto, &names)));
    }
    if let Some(schedules) = snapshot.schedules {
        state
            .automation
            .set_schedules(mapped(schedules, |dto| hub_map::schedule(dto, &names)));
    }
    if let Some(webhooks) = snapshot.webhooks {
        state
            .automation
            .set_webhooks(mapped(webhooks, hub_map::webhook));
    }
    if let Some(checks) = snapshot.health_checks {
        state
            .automation
            .set_health_checks(mapped(checks, hub_map::health_check));
    }
    if let Some(audit) = snapshot.audit {
        state
            .admin
            .set_audit_logs(mapped(audit, |dto| hub_map::audit_entry(dto, &names)));
    }
    if let Some(keys) = snapshot.api_keys {
        state.admin.set_api_keys(mapped(keys, hub_map::api_key));
    }
    if let Some(tokens) = snapshot.enrollment_tokens {
        state
            .admin
            .set_enrollment_tokens(mapped(tokens, |dto| hub_map::enrollment_token(dto, &names)));
    }
    if let Some(posture) = snapshot.posture {
        state.admin.security_posture = Some(hub_map::posture(posture));
    }
    if let Some(whoami) = snapshot.whoami {
        state.signed_in_as = hub_map::signed_in_as(&whoami, &names);
    }
    if let Some(users) = snapshot.users {
        state.admin.set_users(mapped(users, hub_map::user));
    }
}

fn mapped<T, U>(items: Vec<T>, map: impl Fn(T) -> U) -> Vec<U> {
    items.into_iter().map(map).collect()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    use labtether_ui_state::{ListFilter, LogLevelFilter, NodeSummary};

    use super::*;

    /// How many requests one sync makes.
    const REQUESTS: usize = 15;

    fn log(id: &str, unix: i64) -> LogEntrySummary {
        LogEntrySummary {
            id: id.into(),
            asset_id: "n1".into(),
            source: "zfs".into(),
            level: "error".into(),
            message: "pool tank degraded".into(),
            timestamp_unix: unix,
        }
    }

    fn state_with_nas() -> DesktopState {
        let mut state = DesktopState::default();
        state.set_nodes(vec![NodeSummary {
            asset_id: "n1".into(),
            name: "nas01".into(),
            status: "online".into(),
            platform: "linux".into(),
            capabilities: Vec::new(),
            last_seen_unix: 1,
        }]);
        state
    }

    /// Risk: a sync every five seconds clears what a person has selected or filtered, or keeps
    /// moving logs that they paused to read.
    #[test]
    fn a_sync_keeps_selections_filters_and_paused_logs() {
        let mut state = state_with_nas();
        state.infra.containers.set_filter(ListFilter::Narrow);
        state.infra.selected_group_id = Some("g1".into());
        state.access.logs.set_level(LogLevelFilter::Error);
        let group = GroupRecord {
            id: "g1".into(),
            name: "Storage".into(),
            description: String::new(),
            asset_ids: vec!["n1".into()],
            maintenance_windows: Vec::new(),
        };
        let snapshot = FullSyncSnapshot {
            groups: Some(vec![group]),
            logs: Some(vec![log("l1", 10), log("l2", 20)]),
            ..FullSyncSnapshot::default()
        };
        apply_full_sync_snapshot(&mut state, snapshot, 100);
        assert_eq!(state.infra.containers.filter(), &ListFilter::Narrow);
        assert!(state.infra.selected_group().is_some());
        let shown = state.access.logs.rows();
        let newest = shown.shown_at(0).unwrap();
        assert_eq!((newest.id.as_str(), shown.shown_count()), ("l2", 2));
        assert_eq!(newest.asset_name, "nas01");

        state.access.logs.paused_unix = Some(1);
        let snapshot = FullSyncSnapshot {
            logs: Some(vec![log("l3", 30)]),
            ..FullSyncSnapshot::default()
        };
        apply_full_sync_snapshot(&mut state, snapshot, 100);
        assert_eq!(state.access.logs.rows().len(), 2);
    }

    /// Risk: a list the Hub failed to send looks like an empty list, so a person thinks their
    /// groups are gone. An older Hub without one of the routes breaks the whole sync.
    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_list_keeps_its_rows_and_marks_its_page() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let answers: Vec<_> = listener
                .incoming()
                .flatten()
                .take(REQUESTS)
                .map(|stream| thread::spawn(move || answer(stream)))
                .collect();
            answers.into_iter().for_each(|handle| drop(handle.join()));
        });
        let client = HubClient::new(&format!("http://{addr}"), Some("tok".into())).expect("client");
        let snapshot = fetch_full_snapshot(&client, Duration::from_secs(10)).await;
        let _ = server.join();

        let mut state = state_with_nas();
        state.access.logs.set_rows(vec![labtether_ui_state::LogRow {
            id: "old".into(),
            ..Default::default()
        }]);
        apply_full_sync_snapshot(&mut state, snapshot, 100);
        assert_eq!(state.infra.groups.len(), 1);
        assert_eq!(state.signed_in_as.as_deref(), Some("demo (Admin)"));
        assert_eq!(state.access.logs.rows().len(), 1);
        assert!(state.failed_pages.contains(&Page::Logs));
        assert!(!state.failed_pages.contains(&Page::Groups));
    }

    fn answer(mut stream: TcpStream) {
        let mut buf = [0_u8; 4096];
        let read = stream.read(&mut buf).unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..read]);
        let path = head.split_whitespace().nth(1).unwrap_or_default();
        let (status, body) = match path {
            "/api/v2/groups" => ("200 OK", r#"[{"id":"g1","name":"Core"}]"#),
            "/api/v2/whoami" => (
                "200 OK",
                r#"{"user_id":"demo","role":"admin","auth_type":"api_key"}"#,
            ),
            _ => ("404 Not Found", "{}"),
        };
        let length = body.len();
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
             Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        );
        let _ = stream.write_all(reply.as_bytes());
    }
}
