//! Headless GPUI click-through test covering all 19 official LabTether pages.

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use labtether_ui_desktop::DesktopShell;
use labtether_ui_state::{
    ActionItem, ActionRunStatus, ApiKeyItem, AuditLogItem, AuditOutcome, ContainerItem,
    DeliveryStatus, DesktopState, EnrollmentTokenItem, FileEntry, GroupItem, HealthCheckItem,
    HealthStatus, LogRow, Page, RemoteProtocol, RemoteSessionSummary, ScheduleItem, ScheduleKind,
    SecurityPosture, ServiceItem, TerminalSessionSummary, TopologyEdgeItem, TopologyNodeItem,
    UserItem, UserRole, WebhookItem,
};

fn click_selector(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("expected rendered bounds for selector `{selector}`"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn seeded_state() -> DesktopState {
    let mut state = DesktopState::default();
    state.mark_connected();
    state.infra.set_topology(
        vec![
            TopologyNodeItem {
                id: "node-pve01".to_owned(),
                name: "pve01".to_owned(),
                role: "hypervisor".to_owned(),
                status: "online".to_owned(),
                address: "192.0.2.10".to_owned(),
                group_id: Some("grp-core".to_owned()),
            },
            TopologyNodeItem {
                id: "node-nas01".to_owned(),
                name: "nas01".to_owned(),
                role: "storage".to_owned(),
                status: "online".to_owned(),
                address: "192.0.2.20".to_owned(),
                group_id: Some("grp-core".to_owned()),
            },
        ],
        vec![TopologyEdgeItem {
            source_id: "node-pve01".to_owned(),
            target_id: "node-nas01".to_owned(),
            kind: "depends_on".to_owned(),
            latency_ms: Some(1),
            degraded: false,
        }],
    );
    state.infra.set_services(vec![ServiceItem {
        id: "svc-dns".to_owned(),
        name: "CoreDNS".to_owned(),
        host_id: "node-pve01".to_owned(),
        host_name: "pve01".to_owned(),
        protocol: "udp".to_owned(),
        port: 53,
        status: "online".to_owned(),
        latency_ms: Some(2),
        last_check_unix: 1_797_781_740,
        endpoint: "192.0.2.10:53".to_owned(),
    }]);
    state.infra.set_containers(vec![ContainerItem {
        id: "ctr-proxy".to_owned(),
        name: "traefik".to_owned(),
        host_id: "node-pve01".to_owned(),
        host_name: "pve01".to_owned(),
        image: "traefik:latest".to_owned(),
        status: "running".to_owned(),
        ports: vec!["443/tcp".to_owned()],
        uptime_secs: 3_600,
    }]);
    state.infra.set_groups(vec![GroupItem {
        id: "grp-core".to_owned(),
        name: "Core".to_owned(),
        profile: "production".to_owned(),
        member_ids: vec!["node-pve01".to_owned(), "node-nas01".to_owned()],
        maintenance: false,
        maintenance_until_unix: None,
        description: "Primary homelab hosts".to_owned(),
    }]);
    state
        .access
        .terminal
        .set_sessions(vec![TerminalSessionSummary {
            session_id: "term-1".to_owned(),
            asset_id: "node-pve01".to_owned(),
            asset_name: "pve01".to_owned(),
            shell: "/bin/bash".to_owned(),
            status: "connected".to_owned(),
            started_unix: 1_797_781_740,
        }]);
    state.access.files.set_path("/srv/data");
    state.access.files.set_entries(vec![FileEntry {
        name: "backup.tar.zst".to_owned(),
        path: "/srv/data/backup.tar.zst".to_owned(),
        is_dir: false,
        size_bytes: 1_048_576,
        modified_unix: 1_797_781_740,
    }]);
    state.access.remote.set_sessions(vec![RemoteSessionSummary {
        asset_id: "node-pve01".to_owned(),
        asset_name: "pve01".to_owned(),
        protocol: RemoteProtocol::Vnc,
        status: "ready".to_owned(),
        resolution: "1920x1080".to_owned(),
    }]);
    state.access.logs.push_row(LogRow {
        id: "log-1".to_owned(),
        asset_name: "pve01".to_owned(),
        source: "agent".to_owned(),
        level: "warn".to_owned(),
        message: "SMART temperature elevated".to_owned(),
        recorded_unix: 1_797_781_740,
    });
    state.automation.set_actions(vec![ActionItem {
        id: "act-1".to_owned(),
        name: "Restart proxy".to_owned(),
        target_scope: "pve01".to_owned(),
        last_run_status: ActionRunStatus::Never,
        last_run_at: None,
    }]);
    state.automation.set_webhooks(vec![WebhookItem {
        id: "wh-1".to_owned(),
        name: "Alerts".to_owned(),
        url: "https://hooks.example.test/lab".to_owned(),
        enabled: true,
        last_delivery_status: DeliveryStatus::Delivered,
        last_delivery_at: Some("2026-12-21 03:00 UTC".to_owned()),
    }]);
    state.automation.set_schedules(vec![ScheduleItem {
        id: "sch-1".to_owned(),
        name: "Nightly scrub".to_owned(),
        kind: ScheduleKind::Cron("0 3 * * *".to_owned()),
        target_scope: "nas01".to_owned(),
        next_run_at: Some("2026-12-22 03:00 UTC".to_owned()),
        enabled: true,
        last_run_status: ActionRunStatus::Succeeded,
    }]);
    state.automation.set_health_checks(vec![HealthCheckItem {
        id: "hc-1".to_owned(),
        name: "Hub HTTPS".to_owned(),
        target: "https://hub.example.test/healthz".to_owned(),
        status: HealthStatus::Healthy,
        latency_ms: Some(12),
        uptime_bps: 9_995,
        last_checked_at: Some("2026-12-21 03:05 UTC".to_owned()),
    }]);
    state.admin.set_users(vec![UserItem {
        id: "u-1".to_owned(),
        username: "alice".to_owned(),
        email: "alice@example.com".to_owned(),
        role: UserRole::Admin,
        disabled: false,
        last_login_unix: 1_797_781_740,
    }]);
    state.admin.set_api_keys(vec![ApiKeyItem {
        id: "k-1".to_owned(),
        name: "cli".to_owned(),
        key_prefix: "lt_live_abc1".to_owned(),
        role: UserRole::Operator,
        created_unix: 1_797_781_700,
        last_used_unix: 1_797_781_740,
        revoked: false,
    }]);
    state.admin.set_enrollment_tokens(vec![EnrollmentTokenItem {
        id: "et-1".to_owned(),
        label: "rack-a".to_owned(),
        token_prefix: "lt_enr_1234".to_owned(),
        expires_unix: 1_797_868_100,
        uses: 0,
        max_uses: Some(1),
        revoked: false,
    }]);
    state.admin.set_security_posture(SecurityPosture {
        pq_tls_enabled: true,
        strict_pq_enforced: true,
        key_exchange_group: "X25519MLKEM768".to_owned(), // gitleaks:allow
        at_rest_cipher: "AES-256-GCM".to_owned(),
    });
    state.admin.set_audit_logs(
        vec![AuditLogItem {
            id: "aud-1".to_owned(),
            timestamp_unix: 1_797_781_740,
            actor: "alice".to_owned(),
            action: "alert.ack".to_owned(),
            target: "nas01".to_owned(),
            outcome: AuditOutcome::Allowed,
            entry_hash: "0123456789abcdef".to_owned(),
        }],
        Some(true),
    );
    state
}

/// Risk: any of the 19 official LabTether pages could fail to render, overflow sidebar
/// click bounds, or fail to dispatch domain click events inside GPUI.
#[gpui::test]
fn desktop_shell_navigates_and_interacts_across_all_19_pages(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_window, _cx| DesktopShell::new(seeded_state()));

    let nav_cases = [
        ("nav-dashboard", Page::Dashboard),
        ("nav-devices", Page::Devices),
        ("nav-topology", Page::Topology),
        ("nav-services", Page::Services),
        ("nav-containers", Page::Containers),
        ("nav-terminal", Page::Terminal),
        ("nav-files", Page::Files),
        ("nav-remote-view", Page::RemoteView),
        ("nav-logs", Page::Logs),
        ("nav-alerts", Page::Alerts),
        ("nav-actions", Page::Actions),
        ("nav-webhooks", Page::Webhooks),
        ("nav-schedules", Page::Schedules),
        ("nav-groups", Page::Groups),
        ("nav-health", Page::Health),
        ("nav-users", Page::Users),
        ("nav-security", Page::Security),
        ("nav-audit-log", Page::AuditLog),
        ("nav-settings", Page::Settings),
    ];

    for (selector, expected_page) in nav_cases {
        click_selector(cx, selector);
        view.read_with(cx, |shell, _| {
            assert_eq!(shell.state().active_page, expected_page);
        });
    }

    // Spot-check interactive mutations across each new domain group.
    click_selector(cx, "nav-actions");
    click_selector(cx, "run-action-act-1");
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.state().automation.actions[0].last_run_status,
            ActionRunStatus::Queued
        );
    });

    click_selector(cx, "nav-logs");
    click_selector(cx, "logs-toggle-pause");
    view.read_with(cx, |shell, _| {
        assert!(shell.state().access.logs.paused);
    });

    click_selector(cx, "nav-security");
    click_selector(cx, "revoke-api-key-k-1");
    view.read_with(cx, |shell, _| {
        assert!(shell.state().admin.api_keys[0].revoked);
    });

    // Verify command palette opens from the sidebar button and navigates to a selected page.
    click_selector(cx, "open-command-palette");
    view.read_with(cx, |shell, _| {
        assert!(shell.state().palette.open);
    });
    click_selector(cx, "palette-item-page-dashboard");
    view.read_with(cx, |shell, _| {
        assert!(!shell.state().palette.open);
        assert_eq!(shell.state().active_page, Page::Dashboard);
    });
}
