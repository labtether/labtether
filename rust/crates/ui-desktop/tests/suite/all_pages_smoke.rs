//! Clicks through all 19 pages with data on each of them.

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use labtether_client_core::{AlertSummary, NodeSummary};
use labtether_ui_desktop::DesktopShell;
use labtether_ui_state::{
    ActionItem, ApiKeyItem, AuditFilter, AuditLogItem, AuditOutcome, ContainerItem,
    ContainerStatus, DesktopState, EnrollmentTokenItem, GroupItem, HealthCheckItem, HealthStatus,
    ListFilter, LogLevelFilter, LogRow, Page, Relation, RunStatus, ScheduleItem, SecurityPosture,
    ServiceItem, Topology, TopologyEdge, UserItem, WebhookItem,
};

const NOW: i64 = 1_797_781_740;

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing on screen is called `{selector}`"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn node(id: &str, name: &str, status: &str) -> NodeSummary {
    NodeSummary {
        asset_id: id.to_owned(),
        name: name.to_owned(),
        status: status.to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned(), "heartbeat".to_owned()],
        last_seen_unix: NOW,
    }
}

fn seeded_state() -> DesktopState {
    let mut state = DesktopState::default();
    assert!(state.configure_settings("https://hub01:8443", true));
    state.mark_connected(NOW);
    state.lists_loaded = true;
    state.set_nodes(vec![
        node("node-pve01", "pve01", "online"),
        node("node-nas01", "nas01", "degraded"),
    ]);
    state.set_alerts(vec![AlertSummary {
        asset_id: "node-nas01".to_owned(),
        asset_name: "nas01".to_owned(),
        summary: "nas01 reported status degraded".to_owned(),
        active: true,
        acknowledged: false,
        updated_unix: NOW,
    }]);
    seed_infra(&mut state);
    seed_automation(&mut state);
    seed_admin(&mut state);
    state
}

fn seed_infra(state: &mut DesktopState) {
    state.set_topology(Topology::new(vec![TopologyEdge {
        id: "edge-1".to_owned(),
        source_id: "node-nas01".to_owned(),
        target_id: "node-pve01".to_owned(),
        relation: Relation::HostedOn,
        is_read_only: false,
    }]));
    state.infra.set_services(vec![ServiceItem {
        id: "svc-dns".to_owned(),
        name: "CoreDNS".to_owned(),
        category: "network".to_owned(),
        host_id: "node-pve01".to_owned(),
        host_name: "pve01".to_owned(),
        status: HealthStatus::Up,
        url: Some("https://dns.example.test".to_owned()),
        ..ServiceItem::default()
    }]);
    state.infra.set_containers(vec![ContainerItem {
        id: "ctr-proxy".to_owned(),
        name: "traefik".to_owned(),
        host_id: "node-pve01".to_owned(),
        host_name: "pve01".to_owned(),
        image: "traefik:3".to_owned(),
        status: ContainerStatus::Running,
        detail: "Up 10 days".to_owned(),
        ports: vec!["443/tcp".to_owned()],
        controlled_by: Some("docker-01".to_owned()),
    }]);
    state.infra.set_groups(vec![GroupItem {
        id: "grp-core".to_owned(),
        name: "Core".to_owned(),
        description: "Hosts in the rack".to_owned(),
        member_ids: vec!["node-pve01".to_owned(), "node-nas01".to_owned()],
        ..GroupItem::default()
    }]);
    let line = |id: &str, level: &str| LogRow {
        id: id.to_owned(),
        asset_id: "node-pve01".to_owned(),
        asset_name: "pve01".to_owned(),
        source: "smartd".to_owned(),
        level: level.to_owned(),
        message: "Temperature is 58 C".to_owned(),
        recorded_unix: NOW,
    };
    state
        .access
        .logs
        .set_rows(vec![line("log-1", "warn"), line("log-2", "info")]);
}

fn seed_automation(state: &mut DesktopState) {
    let targets = || vec!["nas01".to_owned()];
    state.automation.set_actions(vec![ActionItem {
        id: "act-1".to_owned(),
        name: "Restart proxy".to_owned(),
        step_count: 1,
        targets: targets(),
        last_run_unix: Some(NOW),
        last_run_status: Some(RunStatus::Failed),
        last_error: Some("The agent did not answer.".to_owned()),
        ..ActionItem::default()
    }]);
    state.automation.set_webhooks(vec![WebhookItem {
        id: "wh-1".to_owned(),
        name: "Chat".to_owned(),
        url: "https://hooks.example.test/secret".to_owned(),
        events: vec!["alert.created".to_owned()],
        enabled: true,
        ..WebhookItem::default()
    }]);
    state.automation.set_schedules(vec![ScheduleItem {
        id: "sch-1".to_owned(),
        name: "Nightly scrub".to_owned(),
        cron: "0 3 * * *".to_owned(),
        job: Some("zpool scrub tank".to_owned()),
        targets: targets(),
        enabled: true,
        next_run_unix: Some(NOW + 3_600),
        ..ScheduleItem::default()
    }]);
    state.automation.set_health_checks(vec![HealthCheckItem {
        id: "hc-1".to_owned(),
        name: "Hub".to_owned(),
        target: "https://hub01:8443/healthz".to_owned(),
        status: HealthStatus::Up,
        last_checked_unix: Some(NOW),
        latency_ms: Some(12),
        ..HealthCheckItem::default()
    }]);
}

fn seed_admin(state: &mut DesktopState) {
    state.admin.set_users(vec![UserItem {
        id: "u-1".to_owned(),
        username: "alice".to_owned(),
        role: "admin".to_owned(),
        sign_in: "local".to_owned(),
        created_unix: Some(NOW),
        ..UserItem::default()
    }]);
    state.admin.set_api_keys(vec![ApiKeyItem {
        id: "k-1".to_owned(),
        name: "cli".to_owned(),
        role: "operator".to_owned(),
        created_unix: Some(NOW),
        scopes: vec!["*".to_owned()],
        ..ApiKeyItem::default()
    }]);
    state.admin.set_enrollment_tokens(vec![EnrollmentTokenItem {
        id: "et-1".to_owned(),
        label: "rack-a".to_owned(),
        expires_unix: i64::from(u32::MAX),
        used_unix: None,
        used_by: None,
        revoked: false,
    }]);
    state.admin.security_posture = Some(SecurityPosture {
        pq_tls_enabled: true,
        strict_pq_enforced: true,
        key_exchange_group: "X25519MLKEM768".to_owned(), // gitleaks:allow
        at_rest_cipher: "AES-256-GCM".to_owned(),
    });
    let entry = |id: &str, outcome| AuditLogItem {
        id: id.to_owned(),
        timestamp_unix: NOW,
        actor: "alice".to_owned(),
        event: "alert.ack".to_owned(),
        target: "nas01".to_owned(),
        outcome,
        summary: String::new(),
    };
    state.admin.set_audit_logs(vec![
        entry("aud-1", Some(AuditOutcome::Denied)),
        entry("aud-2", None),
    ]);
}

/// The link or tab of each page, in an order in which its tab is on screen, and what only this
/// page shows when it draws its data.
const PAGES: [(&str, Page, &str); 19] = [
    ("nav-dashboard", Page::Dashboard, "all-devices"),
    ("nav-devices", Page::Devices, "device-row-node-nas01"),
    ("nav-topology", Page::Topology, "topology-node-node-pve01"),
    ("nav-services", Page::Services, "service-row-svc-dns"),
    (
        "nav-containers",
        Page::Containers,
        "container-row-ctr-proxy",
    ),
    ("nav-terminal", Page::Terminal, "header-bar"),
    ("nav-files", Page::Files, "header-bar"),
    ("nav-remote-view", Page::RemoteView, "header-bar"),
    ("nav-logs", Page::Logs, "log-row-log-1"),
    ("nav-alerts", Page::Alerts, "alert-row-node-nas01"),
    ("nav-automations", Page::Actions, "action-row-act-1"),
    ("page-tab-webhooks", Page::Webhooks, "webhook-row-wh-1"),
    ("page-tab-schedules", Page::Schedules, "schedule-row-sch-1"),
    ("nav-settings", Page::Settings, "edit-connection"),
    ("page-tab-groups", Page::Groups, "group-row-grp-core"),
    ("page-tab-health", Page::Health, "health-check-row-hc-1"),
    ("page-tab-users", Page::Users, "user-row-u-1"),
    ("page-tab-security", Page::Security, "api-key-row-k-1"),
    ("page-tab-audit-log", Page::AuditLog, "audit-row-aud-1"),
];

/// Risk: a page cannot be opened from the sidebar, or fails to draw what the Hub sent.
#[gpui::test]
fn every_page_opens_and_shows_its_data(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| DesktopShell::new(seeded_state(), window, cx));
    for (link, page, content) in PAGES {
        click(cx, link);
        view.read_with(cx, |shell, _| assert_eq!(shell.state().active_page, page));
        assert!(cx.debug_bounds(content).is_some(), "{page:?} is empty");
    }
}

/// Risk: a filter does nothing, or a device name does not lead to its device.
#[gpui::test]
fn filters_and_device_links_work(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| DesktopShell::new(seeded_state(), window, cx));
    click(cx, "nav-devices");
    click(cx, "devices-filter-attention");
    assert!(cx.debug_bounds("device-row-node-pve01").is_none());

    click(cx, "nav-logs");
    click(cx, "logs-filter-warn");
    assert!(cx.debug_bounds("log-row-log-2").is_none());
    click(cx, "logs-toggle-pause");

    click(cx, "nav-settings");
    click(cx, "page-tab-audit-log");
    click(cx, "audit-filter-denied");
    assert!(cx.debug_bounds("audit-row-aud-2").is_none());
    view.read_with(cx, |shell, _| {
        let state = shell.state();
        assert_eq!(state.nodes.filter().list, ListFilter::Narrow);
        assert_eq!(
            state.access.logs.rows().filter().level,
            LogLevelFilter::Warn
        );
        assert!(state.access.logs.is_paused());
        assert_eq!(state.admin.audit_logs.filter(), &AuditFilter::Denied);
    });

    click(cx, "nav-containers");
    click(cx, "container-host-ctr-proxy");
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.state().active_page, Page::Devices);
        assert_eq!(
            shell.state().selected_asset_id.as_deref(),
            Some("node-pve01")
        );
    });

    click(cx, "open-command-palette");
    click(cx, "palette-item-page-dashboard");
    view.read_with(cx, |shell, _| {
        assert!(!shell.state().palette.open);
        assert_eq!(shell.state().active_page, Page::Dashboard);
    });
}
