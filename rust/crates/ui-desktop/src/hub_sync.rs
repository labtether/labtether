//! Puts the lists that the Hub sent into `DesktopState`.

use labtether_ui_state::{DesktopState, Page};

use crate::hub_lists::{FullSyncSnapshot, ListAnswer, Outcome};
use crate::hub_map::{self, Names};
use crate::hub_records;

/// Puts a snapshot into `state`. Selections, filters and paused logs stay. A list that did not
/// arrive keeps its last rows, and its page goes into `failed_pages`. Returns whether a page
/// could look different now.
pub fn apply_full_sync_snapshot(state: &mut DesktopState, snapshot: FullSyncSnapshot) -> bool {
    let mut changed = !std::mem::replace(&mut state.lists_loaded, true);
    for (page, outcome) in snapshot.pages() {
        changed |= outcome == Outcome::New;
        changed |= set_listed(&mut state.failed_pages, page, outcome == Outcome::Failed);
        changed |= set_listed(
            &mut state.closed_pages,
            page,
            outcome == Outcome::NotAllowed,
        );
    }
    changed |= snapshot.has_new();

    let names = snapshot.needs_names().then(|| Names::new(state, &snapshot));
    let names_ref = || names.as_ref().expect("names built when needed");
    if let Some(edges) = snapshot.edges.into_new() {
        state.set_topology(hub_map::topology(edges));
    }
    let infra = &mut state.infra;
    if let Some(services) = rows(snapshot.services, |dto| {
        hub_records::service(dto, names_ref())
    }) {
        infra.set_services(services);
    }
    if let Some(containers) = rows(snapshot.containers, |dto| {
        hub_map::container(dto, names_ref())
    }) {
        infra.set_containers(containers);
    }
    if let Some(hosts) = rows(snapshot.container_hosts, hub_map::container_host) {
        infra.set_container_hosts(hosts);
    }
    if let Some(hosts) = rows(snapshot.docker_hosts, |dto| (dto.id, dto.address)) {
        infra.docker_addresses = hosts.into_iter().collect();
    }
    if let Some(volumes) = snapshot.storage.into_new() {
        infra.volumes = volumes;
    }
    if let Some(groups) = rows(snapshot.groups, hub_map::group) {
        infra.set_groups(groups);
    }
    if let Some(silences) = rows(snapshot.silences, hub_map::silence) {
        infra.silences = silences.into_iter().flatten().collect();
    }
    if let Some(logs) = rows(snapshot.logs, |dto| hub_map::log_row(dto, names_ref())) {
        state.access.logs.set_rows(logs);
    }
    let automation = &mut state.automation;
    if let Some(actions) = rows(snapshot.actions, |dto| {
        hub_records::action(dto, names_ref())
    }) {
        automation.set_actions(actions);
    }
    if let Some(schedules) = rows(snapshot.schedules, |dto| {
        hub_records::schedule(dto, names_ref())
    }) {
        automation.set_schedules(schedules);
    }
    if let Some(webhooks) = rows(snapshot.webhooks, hub_records::webhook) {
        automation.set_webhooks(webhooks);
    }
    if let Some(checks) = rows(snapshot.health_checks, hub_records::health_check) {
        automation.set_health_checks(checks);
    }
    if let Some(rules) = rows(snapshot.alert_rules, hub_records::alert_rule) {
        automation.set_alert_rules(rules.into_iter().flatten().collect());
    }
    if let Some(channels) = snapshot.notifications.into_new() {
        state.channels = Some(channels);
    }
    let admin = &mut state.admin;
    if let Some(audit) = rows(snapshot.audit, hub_map::audit_entry) {
        admin.set_audit_logs(audit);
    }
    if let Some(connections) = snapshot.connections.into_new() {
        admin.connections = connections;
    }
    if let Some(consoles) = snapshot.consoles.into_new() {
        admin.consoles = consoles;
    }
    if let Some(keys) = rows(snapshot.api_keys, hub_map::api_key) {
        admin.set_api_keys(keys);
    }
    if let Some(tokens) = rows(snapshot.enrollment_tokens, |dto| {
        hub_map::enrollment_token(dto, names_ref())
    }) {
        admin.set_enrollment_tokens(tokens);
    }
    if let Some(devices) = snapshot.device_access.into_new() {
        let working = devices.into_iter().filter(|device| !device.revoked);
        admin.devices_with_access = working.map(|device| device.asset_id).collect();
    }
    if let Some(recordings) = snapshot.recordings.into_new() {
        admin.recordings = Some(recordings);
    }
    if let Some(posture) = snapshot.posture.into_new() {
        admin.security_posture = Some(hub_map::posture(posture));
    }
    if let Some(updates) = snapshot.agent_updates.into_new() {
        admin.agent_updates = Some(updates);
    }
    if let Some(status) = snapshot.account_status.into_new() {
        admin.account_exists = Some(status.account_exists);
    }
    if let Some(fingerprint) = snapshot.ca_fingerprint.into_new() {
        admin.ca_fingerprint = fingerprint;
    }
    if let Some(users) = rows(snapshot.users, hub_map::user) {
        admin.set_users(users);
    }
    if let Some(status) = snapshot.two_factor.into_new() {
        admin.two_factor = Some(status);
    }
    if let Some(sessions) = snapshot.sessions.into_new() {
        admin.set_sessions(sessions);
    }
    if let Some(settings) = snapshot.single_sign_on.into_new() {
        admin.single_sign_on = Some(settings);
    }
    if let Some(tailscale) = snapshot.tailscale.into_new() {
        admin.tailscale = Some(tailscale);
    }
    if let Some(whoami) = snapshot.whoami.into_new() {
        let rights = hub_map::rights(&whoami);
        let username = state.settings.username.as_deref();
        state.signed_in_as = Some(hub_map::signed_in_as(&rights, names_ref(), username));
        state.rights = Some(rights);
    }
    changed
}

fn rows<T, U>(answer: ListAnswer<Vec<T>>, map: impl Fn(T) -> U) -> Option<Vec<U>> {
    let records = answer.into_new()?;
    Some(records.into_iter().map(map).collect())
}

/// Returns whether that changed anything.
fn set_listed(pages: &mut Vec<Page>, page: Page, listed: bool) -> bool {
    let was_listed = pages.contains(&page);
    if listed && !was_listed {
        pages.push(page);
    } else if was_listed && !listed {
        pages.retain(|other| *other != page);
    }
    listed != was_listed
}
#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    use labtether_client_core::HubClient;
    use labtether_client_core::endpoints::LogEntrySummary;
    use labtether_client_core::fleet_records::GroupRecord;
    use labtether_ui_state::{ListFilter, LogLevelFilter, NodeSummary};

    use super::*;
    use crate::hub_lists::{List, ListSet, ListTags, fetch_lists};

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

    /// Risk: a sync every few seconds clears what a person has selected or filtered, or keeps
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
            version: String::new(),
        };
        let snapshot = FullSyncSnapshot {
            groups: ListAnswer::New(vec![group]),
            logs: ListAnswer::New(vec![log("l1", 10), log("l2", 20)]),
            ..FullSyncSnapshot::default()
        };
        assert!(apply_full_sync_snapshot(&mut state, snapshot));
        assert_eq!(state.infra.containers.filter(), &ListFilter::Narrow);
        assert!(state.infra.selected_group().is_some());
        let shown = state.access.logs.rows();
        let newest = shown.shown_at(0).unwrap();
        assert_eq!((newest.id.as_str(), shown.shown_count()), ("l2", 2));
        assert_eq!(newest.asset_name, "nas01");

        state.access.logs.paused_unix = Some(1);
        let snapshot = FullSyncSnapshot {
            logs: ListAnswer::New(vec![log("l3", 30)]),
            ..FullSyncSnapshot::default()
        };
        apply_full_sync_snapshot(&mut state, snapshot);
        assert_eq!(state.access.logs.rows().len(), 2);
    }

    /// Risk: a list the Hub failed to send looks like an empty list, so a person thinks their
    /// groups are gone, or the app draws again and again although nothing changed.
    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_list_keeps_its_rows_and_marks_its_page() {
        const ASKED: [List; 4] = [List::Groups, List::Webhooks, List::Users, List::WhoAmI];
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                thread::spawn(move || answer(stream));
            }
        });
        let client = HubClient::new(&format!("http://{addr}"), Some("tok".into())).expect("client");
        let mut tags = ListTags::default();
        let wanted = ListSet::of(&ASKED);
        let mut state = state_with_nas();
        state
            .automation
            .set_webhooks(vec![labtether_ui_state::WebhookItem::default()]);
        state.settings.username = Some("demo".into());

        let first = fetch_lists(&client, &mut tags, wanted, None).await;
        assert!(apply_full_sync_snapshot(&mut state, first));
        assert_eq!(state.infra.groups.len(), 1);
        assert_eq!(state.signed_in_as.as_deref(), Some("demo (Operator)"));
        assert_eq!(state.automation.webhooks.len(), 1);
        assert_eq!(state.failed_pages, [Page::Webhooks]);
        assert_eq!(state.closed_pages, [Page::Users]);

        let second = fetch_lists(&client, &mut tags, wanted, None).await;
        assert_eq!(second.groups, ListAnswer::Unchanged);
        assert!(!apply_full_sync_snapshot(&mut state, second));
        assert_eq!(state.infra.groups.len(), 1);
    }

    fn answer(mut stream: TcpStream) {
        let mut buf = [0_u8; 4096];
        let read = stream.read(&mut buf).unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..read]).to_ascii_lowercase();
        let path = head.split_whitespace().nth(1).unwrap_or_default();
        let (status, body) = match path {
            _ if head.contains("if-none-match: \"v1\"") => ("304 Not Modified", ""),
            "/api/v2/groups" => ("200 OK", r#"[{"id":"g1","name":"Core"}]"#),
            "/api/v2/users" => ("403 Forbidden", "{}"),
            "/api/v2/whoami" => (
                "200 OK",
                r#"{"user_id":"usr_1","role":"operator","auth_type":"session"}"#,
            ),
            _ => ("500 Internal Server Error", "{}"),
        };
        let length = body.len();
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nETag: \"v1\"\r\n\
             Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        );
        let _ = stream.write_all(reply.as_bytes());
    }
}
