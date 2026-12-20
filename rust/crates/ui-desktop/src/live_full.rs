//! Full v2 Hub API synchronization, DTO mapping, and action dispatch for `DesktopState`.

use std::collections::HashMap;

use labtether_client_core::endpoints::*;
use labtether_client_core::{ClientError, HubClient};
use labtether_ui_state::*;

use crate::views::format_unix_timestamp;

const DEFAULT_FETCH_LIMIT: u32 = 200;

/// Mapped v2 Hub snapshot ready to apply onto [`DesktopState`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FullSyncSnapshot {
    pub groups: Vec<GroupItem>,
    pub topology_edges: Vec<TopologyEdgeItem>,
    pub services: Vec<ServiceItem>,
    pub actions: Vec<ActionItem>,
    pub schedules: Vec<ScheduleItem>,
    pub webhooks: Vec<WebhookItem>,
    pub logs: Vec<LogRow>,
    pub audit_logs: Vec<AuditLogItem>,
    pub health_checks: Vec<HealthCheckItem>,
    pub whoami: Option<WhoAmIResponse>,
}

/// Maps a Hub group summary into the desktop group row model.
pub fn map_group(dto: GroupSummary) -> GroupItem {
    let word = if dto.node_count == 1 { "node" } else { "nodes" };
    let description = match (trim_opt(dto.parent_group_id.as_deref()), dto.node_count) {
        (Some(p), 0) => format!("Parent {p}"),
        (Some(p), n) => format!("{n} {word}, parent {p}"),
        (None, 0) => String::new(),
        (None, n) => format!("{n} {word}"),
    };
    GroupItem {
        id: dto.id,
        name: dto.name,
        profile: dto.slug,
        description,
        ..Default::default()
    }
}

/// Maps a Hub topology edge summary; health is omitted by the DTO so `degraded` stays `false`.
pub fn map_topology_edge(dto: TopologyEdgeSummary) -> TopologyEdgeItem {
    TopologyEdgeItem {
        source_id: dto.source_asset_id,
        target_id: dto.target_asset_id,
        kind: dto.relationship_type,
        ..Default::default()
    }
}

/// Maps a Hub service summary, deriving scheme and port from its endpoint URL when present.
pub fn map_service(dto: ServiceSummary) -> ServiceItem {
    let endpoint = trim_opt(dto.url.as_deref()).unwrap_or_default().to_owned();
    let (protocol, port) = parse_endpoint(&endpoint).unwrap_or((dto.category, 0));
    ServiceItem {
        id: dto.id,
        name: dto.name,
        host_id: dto.host_asset_id.clone(),
        host_name: dto.host_asset_id,
        protocol,
        port,
        status: dto.status,
        endpoint,
        ..Default::default()
    }
}

/// Maps a Hub saved action summary into the desktop actions row model.
pub fn map_action(dto: ActionSummary) -> ActionItem {
    ActionItem {
        id: dto.id,
        name: dto.name,
        target_scope: format_targets(&dto.targets),
        last_run_status: ActionRunStatus::Never,
        last_run_at: None,
    }
}

/// Maps a Hub schedule summary into the desktop schedule row model.
pub fn map_schedule(dto: ScheduleSummary) -> ScheduleItem {
    ScheduleItem {
        id: dto.id,
        name: dto.name,
        kind: ScheduleKind::Cron(dto.cron_expr),
        target_scope: format_targets(&dto.targets),
        next_run_at: format_optional_unix(dto.next_run_unix),
        enabled: dto.enabled,
        last_run_status: map_run_status(dto.last_run_status.as_deref()),
    }
}

/// Maps a Hub webhook summary without guessing delivery success from `last_triggered_unix`.
pub fn map_webhook(dto: WebhookSummary) -> WebhookItem {
    WebhookItem {
        id: dto.id,
        name: dto.name,
        url: dto.url,
        enabled: dto.enabled,
        last_delivery_status: DeliveryStatus::Never,
        last_delivery_at: format_optional_unix(dto.last_triggered_unix),
    }
}

/// Maps a Hub log entry summary into a desktop log row.
pub fn map_log_row(dto: LogEntrySummary) -> LogRow {
    LogRow {
        id: dto.id,
        asset_name: dto.asset_id,
        source: dto.source,
        level: dto.level,
        message: dto.message,
        recorded_unix: dto.timestamp_unix,
    }
}

/// Maps a Hub audit event summary into a desktop audit log row.
pub fn map_audit_item(dto: AuditEventSummary) -> AuditLogItem {
    let actor = trim_opt(dto.actor_id.as_deref())
        .unwrap_or("system")
        .to_owned();
    AuditLogItem {
        id: dto.id,
        timestamp_unix: dto.timestamp_unix,
        actor,
        action: dto.kind,
        target: dto.target.unwrap_or_default().trim().to_owned(),
        outcome: map_audit_outcome(dto.decision.as_deref()),
        entry_hash: String::new(),
    }
}

/// Maps a Hub synthetic health check summary without fabricating latency or uptime values.
pub fn map_health_check(dto: HealthCheckSummary) -> HealthCheckItem {
    HealthCheckItem {
        id: dto.id,
        name: dto.name,
        target: dto.target,
        status: map_health_status(dto.last_status.as_deref()),
        latency_ms: None,
        uptime_bps: 0,
        last_checked_at: format_optional_unix(dto.last_run_unix),
    }
}

/// Applies a fetched snapshot onto `state`, preserving active selections, filters, and paused logs.
pub fn apply_full_sync_snapshot(state: &mut DesktopState, snapshot: FullSyncSnapshot) {
    let names: HashMap<&str, &str> = state
        .nodes
        .iter()
        .map(|n| (n.asset_id.as_str(), n.name.as_str()))
        .collect();
    let resolve = |id: &str| names.get(id).copied().unwrap_or(id).to_owned();
    let services = snapshot
        .services
        .into_iter()
        .map(|mut s| {
            if s.host_name == s.host_id {
                s.host_name = resolve(&s.host_id);
            }
            s
        })
        .collect();
    state
        .infra
        .set_topology(state.infra.topology_nodes.clone(), snapshot.topology_edges);
    state.infra.set_services(services);
    state.infra.set_groups(snapshot.groups);
    if !state.access.logs.paused {
        state.access.logs.clear();
        for mut row in snapshot.logs {
            row.asset_name = resolve(&row.asset_name);
            state.access.logs.push_row(row);
        }
    }
    state.automation.set_actions(snapshot.actions);
    state.automation.set_schedules(snapshot.schedules);
    state.automation.set_webhooks(snapshot.webhooks);
    state.automation.set_health_checks(snapshot.health_checks);
    let verified = state.admin.audit_chain_verified;
    state.admin.set_audit_logs(snapshot.audit_logs, verified);
}

/// Concurrently fetches all v2 endpoints, tolerating optional 404 or failed endpoints.
pub async fn fetch_full_snapshot(client: &HubClient) -> FullSyncSnapshot {
    let (groups, edges, services, actions, schedules, webhooks, logs, audit, checks, whoami) = tokio::join!(
        client.list_groups(),
        client.list_topology_edges(),
        client.list_services(),
        client.list_actions(),
        client.list_schedules(),
        client.list_webhooks(),
        client.list_logs(None, None, Some(DEFAULT_FETCH_LIMIT)),
        client.list_audit_events(Some(DEFAULT_FETCH_LIMIT)),
        client.list_health_checks(),
        client.whoami(),
    );
    FullSyncSnapshot {
        groups: optional_list(groups, map_group),
        topology_edges: optional_list(edges, map_topology_edge),
        services: optional_list(services, map_service),
        actions: optional_list(actions, map_action),
        schedules: optional_list(schedules, map_schedule),
        webhooks: optional_list(webhooks, map_webhook),
        logs: optional_list(logs, map_log_row),
        audit_logs: optional_list(audit, map_audit_item),
        health_checks: optional_list(checks, map_health_check),
        whoami: whoami.ok(),
    }
}

/// Dispatches execution of a saved action on the Hub.
pub async fn dispatch_action_run(
    client: &HubClient,
    action_id: &str,
) -> Result<ActionRunResponse, ClientError> {
    client.run_action(action_id).await
}

fn optional_list<T, U>(result: Result<Vec<T>, ClientError>, map: fn(T) -> U) -> Vec<U> {
    result
        .map(|items| items.into_iter().map(map).collect())
        .unwrap_or_default()
}

fn trim_opt(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|value| !value.is_empty())
}

fn norm_opt(raw: Option<&str>) -> String {
    raw.map(str::trim).unwrap_or_default().to_ascii_lowercase()
}

fn format_optional_unix(unix: Option<i64>) -> Option<String> {
    unix.filter(|&ts| ts > 0).map(format_unix_timestamp)
}

fn format_targets(targets: &[String]) -> String {
    let items: Vec<_> = targets.iter().filter_map(|t| trim_opt(Some(t))).collect();
    if items.is_empty() {
        "None".into()
    } else {
        items.join(", ")
    }
}

fn map_run_status(raw: Option<&str>) -> ActionRunStatus {
    match norm_opt(raw).as_str() {
        "queued" | "pending" => ActionRunStatus::Queued,
        "running" | "in_progress" => ActionRunStatus::Running,
        "succeeded" | "success" | "ok" | "completed" | "passed" => ActionRunStatus::Succeeded,
        "failed" | "error" | "cancelled" | "canceled" | "timeout" | "timed_out" => {
            ActionRunStatus::Failed
        }
        _ => ActionRunStatus::Never,
    }
}

fn map_audit_outcome(decision: Option<&str>) -> AuditOutcome {
    match norm_opt(decision).as_str() {
        "denied" | "deny" | "rejected" | "blocked" | "forbidden" | "unauthorized" | "failed"
        | "error" => AuditOutcome::Denied,
        _ => AuditOutcome::Allowed,
    }
}

fn map_health_status(raw: Option<&str>) -> HealthStatus {
    match norm_opt(raw).as_str() {
        "up" | "healthy" | "ok" | "online" | "pass" | "passing" | "succeeded" => {
            HealthStatus::Healthy
        }
        "down" | "failed" | "error" | "offline" | "timeout" | "critical" => HealthStatus::Down,
        _ => HealthStatus::Degraded,
    }
}

fn parse_endpoint(endpoint: &str) -> Option<(String, u16)> {
    let (scheme_raw, rest) = endpoint.split_once("://")?;
    let scheme = scheme_raw.trim().to_ascii_lowercase();
    if scheme.is_empty() {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let hp = authority.rsplit_once('@').map_or(authority, |(_, v)| v);
    let explicit = match hp.strip_prefix('[') {
        Some(tail) => tail.split_once(']').and_then(|(_, p)| p.strip_prefix(':')),
        None => hp.rsplit_once(':').map(|(_, p)| p),
    }
    .and_then(|p| p.parse::<u16>().ok());
    let default = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => 0,
    };
    Some((scheme, explicit.unwrap_or(default)))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    use super::*;

    /// Risk: mappers drop metadata, mark critical edges degraded, misclassify statuses,
    /// or fabricate webhook delivery success and uptime.
    #[test]
    fn maps_all_dtos_accurately() {
        let g = |p: Option<&str>, n| GroupSummary {
            id: "g".into(),
            name: "Core".into(),
            slug: "core".into(),
            parent_group_id: p.map(Into::into),
            sort_order: 1,
            node_count: n,
            updated_unix: 1,
        };
        let g1 = map_group(g(Some("root"), 3));
        assert!(
            g1.profile == "core" && !g1.maintenance && g1.description == "3 nodes, parent root"
        );
        assert_eq!(map_group(g(None, 1)).description, "1 node");
        assert_eq!(map_group(g(Some("r"), 0)).description, "Parent r");
        assert_eq!(map_group(g(None, 0)).description, "");
        let e = map_topology_edge(TopologyEdgeSummary {
            id: "e1".into(),
            source_asset_id: "n1".into(),
            target_asset_id: "n2".into(),
            relationship_type: "hosts".into(),
            criticality: "critical".into(),
            origin: "m".into(),
        });
        assert!(e.source_id == "n1" && e.target_id == "n2" && e.kind == "hosts");
        assert!(!e.degraded && e.latency_ms.is_none());
        let svc = |url: Option<&str>| ServiceSummary {
            id: "s".into(),
            name: "s".into(),
            category: "Net".into(),
            status: "online".into(),
            host_asset_id: "n1".into(),
            url: url.map(Into::into),
        };
        let https = map_service(svc(Some("https://[::1]:8443/h")));
        let plain = map_service(svc(None));
        assert!(https.protocol == "https" && https.port == 8443);
        assert!(map_service(svc(Some("http://p.example.test"))).port == 80);
        assert!(plain.protocol == "Net" && plain.port == 0);
        let a = map_action(ActionSummary {
            id: "a1".into(),
            name: "Reload".into(),
            description: None,
            step_count: 1,
            targets: vec![" n1 ".into(), " ".into(), "n2".into()],
            created_by: "u".into(),
        });
        assert!(a.target_scope == "n1, n2" && a.last_run_status == ActionRunStatus::Never);
        let s = map_schedule(ScheduleSummary {
            id: "s1".into(),
            name: "Night".into(),
            cron_expr: "0 3 * * *".into(),
            targets: Vec::new(),
            enabled: true,
            last_run_unix: None,
            next_run_unix: Some(1_700_000_000),
            last_run_status: Some("succeeded".into()),
        });
        assert!(s.kind == ScheduleKind::Cron("0 3 * * *".into()) && s.target_scope == "None");
        assert!(s.next_run_at.as_deref() == Some("2023-11-14 22:13 UTC"));
        assert!(s.last_run_status == ActionRunStatus::Succeeded);
        let w = map_webhook(WebhookSummary {
            id: "w1".into(),
            name: "Hook".into(),
            url: "https://hooks.example.test".into(),
            events: Vec::new(),
            enabled: false,
            created_by: "u".into(),
            last_triggered_unix: Some(1_700_000_000),
        });
        assert!(w.last_delivery_status == DeliveryStatus::Never && w.last_delivery_at.is_some());
        let chk = |st: Option<&str>, ts| HealthCheckSummary {
            id: "h".into(),
            name: "h".into(),
            check_type: "http".into(),
            target: "t".into(),
            interval_seconds: 60,
            enabled: true,
            last_status: st.map(Into::into),
            last_run_unix: ts,
        };
        let up = map_health_check(chk(Some("up"), Some(0)));
        assert!(up.status == HealthStatus::Healthy && up.uptime_bps == 0);
        assert!(up.last_checked_at.is_none());
        assert!(map_health_check(chk(Some("down"), None)).status == HealthStatus::Down);
        assert!(map_health_check(chk(None, None)).status == HealthStatus::Degraded);
        let log = map_log_row(LogEntrySummary {
            id: "l1".into(),
            asset_id: "n1".into(),
            source: "sys".into(),
            level: "error".into(),
            message: "exit".into(),
            timestamp_unix: 10,
        });
        assert!(log.id == "l1" && log.asset_name == "n1" && log.recorded_unix == 10);
        let aud = AuditEventSummary {
            id: "a1".into(),
            kind: "op".into(),
            actor_id: None,
            target: Some(" n1 ".into()),
            decision: Some("denied".into()),
            timestamp_unix: 20,
        };
        let d = map_audit_item(aud.clone());
        assert!(d.actor == "system" && d.target == "n1" && d.outcome == AuditOutcome::Denied);
        assert!(d.entry_hash.is_empty());
        let ok = map_audit_item(AuditEventSummary {
            actor_id: Some("u".into()),
            decision: Some("applied".into()),
            ..aud
        });
        assert!(ok.actor == "u" && ok.outcome == AuditOutcome::Allowed);
    }

    /// Risk: full sync wipes user selections, log/audit filters, paused logs, topology nodes,
    /// or hash-chain verification status.
    #[test]
    fn apply_full_sync_preserves_state() {
        let mut st = DesktopState::default();
        st.set_nodes(vec![NodeSummary {
            asset_id: "n1".into(),
            name: "nas01".into(),
            status: "online".into(),
            platform: "linux".into(),
            capabilities: Vec::new(),
            last_seen_unix: 1,
        }]);
        let topo = TopologyNodeItem {
            id: "n1".into(),
            name: "nas01".into(),
            ..Default::default()
        };
        st.infra.set_topology(vec![topo], Vec::new());
        st.infra.select_topology_node(Some("n1".into()));
        st.infra.select_service(Some("s1".into()));
        st.infra.select_group(Some("g1".into()));
        st.infra.set_containers_running_only(true);
        let ctr = ContainerItem {
            id: "c1".into(),
            status: "running".into(),
            ..Default::default()
        };
        st.infra.set_containers(vec![ctr]);
        st.access.logs.level_filter = LogLevelFilter::Error;
        st.admin.set_audit_filter(AuditOutcomeFilter::Denied);
        st.admin.audit_chain_verified = Some(true);
        let mut snap = FullSyncSnapshot::default();
        snap.groups.push(GroupItem {
            id: "g1".into(),
            ..Default::default()
        });
        snap.logs.push(LogRow {
            id: "l1".into(),
            asset_name: "n1".into(),
            ..Default::default()
        });
        snap.services.push(ServiceItem {
            id: "s1".into(),
            host_id: "n1".into(),
            host_name: "n1".into(),
            ..Default::default()
        });
        apply_full_sync_snapshot(&mut st, snap);
        let (inf, lg, adm) = (&st.infra, &st.access.logs, &st.admin);
        assert!(inf.selected_topology_node_id.as_deref() == Some("n1"));
        assert!(inf.selected_service_id.as_deref() == Some("s1"));
        assert!(inf.selected_group_id.as_deref() == Some("g1"));
        assert!(inf.containers_running_only && inf.containers.len() == 1);
        assert!(inf.services[0].host_name == "nas01" && lg.rows()[0].asset_name == "nas01");
        assert!(lg.level_filter == LogLevelFilter::Error);
        assert!(
            adm.audit_filter == AuditOutcomeFilter::Denied
                && adm.audit_chain_verified == Some(true)
        );
        st.access.logs.paused = true;
        apply_full_sync_snapshot(&mut st, FullSyncSnapshot::default());
        assert!(st.access.logs.rows().len() == 1 && st.infra.selected_service_id.is_none());
        assert!(st.infra.selected_group_id.is_none());
    }

    /// Risk: a 404 from an older Hub breaks the entire snapshot sync, or unsafe action IDs
    /// bypass validation before sending POST requests.
    #[tokio::test(flavor = "current_thread")]
    async fn fetch_tolerates_404_and_dispatches_action_run() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = thread::spawn(move || {
            let hs: Vec<_> = listener
                .incoming()
                .flatten()
                .take(11)
                .map(|s| thread::spawn(move || respond_mock(s)))
                .collect();
            hs.into_iter().for_each(|h| drop(h.join()));
        });
        let client = HubClient::new(&format!("http://{addr}"), Some("tok".into())).expect("client");
        let snap = fetch_full_snapshot(&client).await;
        let who = snap.whoami.as_ref().map(|w| w.user_id.as_str());
        assert!(snap.groups.len() == 1 && who == Some("demo"));
        assert!(snap.topology_edges.is_empty() && snap.services.is_empty() && snap.logs.is_empty());
        assert!(snap.audit_logs.is_empty() && snap.health_checks.is_empty());
        let bad = dispatch_action_run(&client, "../bad").await;
        assert!(matches!(bad, Err(ClientError::InvalidUrl(_))));
        let run = dispatch_action_run(&client, "act-1").await.expect("run");
        assert!(run.action_id == "act-1" && run.steps.len() == 1);
        let _ = srv.join();
    }

    fn respond_mock(mut stream: TcpStream) {
        let mut buf = [0_u8; 4096];
        let n = stream.read(&mut buf).unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]);
        let mut p = head.lines().next().unwrap_or_default().split_whitespace();
        let (st, body) = match (p.next().unwrap_or(""), p.next().unwrap_or("")) {
            ("GET", "/api/v2/groups") => (
                "200 OK",
                r#"[{"id":"g1","name":"C","slug":"c","updated_unix":1}]"#,
            ),
            ("GET", "/api/v2/whoami") => (
                "200 OK",
                r#"{"user_id":"demo","role":"admin","auth_type":"b"}"#,
            ),
            ("POST", "/api/v2/actions/act-1/run") => (
                "200 OK",
                r#"{"action_id":"act-1","steps":[{"name":"r","target":"n1"}]}"#,
            ),
            _ => ("404 Not Found", "{}"),
        };
        let len = body.len();
        let hdr = format!(
            "HTTP/1.1 {st}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}"
        );
        let _ = stream.write_all(hdr.as_bytes());
    }
}
