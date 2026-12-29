//! Sample groups, maintenance window, services, actions, schedules, webhooks, update plans,
//! web services, health checks, and topology edges for read-only demo mode.

use labtether_client_core::endpoints::{HealthCheckSummary, ServiceSummary};

use crate::AppState;
use crate::routes_fleet::{
    ActionStep, GroupRecord, MaintenanceWindowRecord, SavedActionRecord, ScheduleRecord,
    ServiceRecord, UpdatePlanRecord, WebhookRecord,
};
use crate::routes_v2_compat::CheckResult;
use crate::topology_edges::Edge;

pub(super) fn seed_fleet_and_topology(state: &AppState, now: i64) {
    let groups = vec![
        GroupRecord {
            id: "grp-demo-core".to_owned(),
            name: "Core Infrastructure".to_owned(),
            slug: "core-infrastructure".to_owned(),
            description: "Hypervisor, storage, and DNS edge".to_owned(),
            asset_ids: vec!["pve01".to_owned(), "nas01".to_owned(), "pi01".to_owned()],
            node_count: 3,
            maintenance_windows: vec![MaintenanceWindowRecord {
                id: "mw-demo-1".to_owned(),
                group_id: "grp-demo-core".to_owned(),
                name: "Weekly ZFS scrub".to_owned(),
                start_unix: now + 21_600,
                end_unix: now + 28_800,
                suppress_alerts: true,
                block_actions: false,
                block_updates: true,
                created_unix: now - 86_400,
            }],
            created_unix: now - 86_400 * 30,
            updated_unix: now - 3_600,
        },
        GroupRecord {
            id: "grp-demo-apps".to_owned(),
            name: "App & Container Hosts".to_owned(),
            slug: "app-container-hosts".to_owned(),
            description: "Docker, proxy, and media servers".to_owned(),
            asset_ids: vec![
                "docker01".to_owned(),
                "web01".to_owned(),
                "media01".to_owned(),
            ],
            node_count: 3,
            maintenance_windows: Vec::new(),
            created_unix: now - 86_400 * 25,
            updated_unix: now - 7_200,
        },
        GroupRecord {
            id: "grp-demo-guests".to_owned(),
            name: "Virtual Guests".to_owned(),
            slug: "virtual-guests".to_owned(),
            description: "Proxmox VMs and LXC containers".to_owned(),
            asset_ids: vec![
                "pve01-vm-101".to_owned(),
                "pve01-lxc-201".to_owned(),
                "pve01-vm-102".to_owned(),
            ],
            node_count: 3,
            maintenance_windows: Vec::new(),
            created_unix: now - 86_400 * 20,
            updated_unix: now - 10_800,
        },
    ];
    let services = vec![
        ServiceRecord {
            id: "svc-demo-1".to_owned(),
            asset_id: "web01".to_owned(),
            name: "nginx".to_owned(),
            state: "running".to_owned(),
            protocol: "https".to_owned(),
            port: Some(443),
            created_unix: now - 86_400 * 20,
        },
        ServiceRecord {
            id: "svc-demo-2".to_owned(),
            asset_id: "docker01".to_owned(),
            name: "postgresql".to_owned(),
            state: "running".to_owned(),
            protocol: "tcp".to_owned(),
            port: Some(5432),
            created_unix: now - 86_400 * 20,
        },
        ServiceRecord {
            id: "svc-demo-3".to_owned(),
            asset_id: "pi01".to_owned(),
            name: "pihole-FTL".to_owned(),
            state: "running".to_owned(),
            protocol: "udp".to_owned(),
            port: Some(53),
            created_unix: now - 86_400 * 20,
        },
    ];
    let actions = vec![
        SavedActionRecord {
            id: "act-demo-1".to_owned(),
            name: "Check ZFS pool status".to_owned(),
            description: "Prints zpool status for tank and fast-nvme".to_owned(),
            steps: vec![ActionStep {
                name: "Inspect pools".to_owned(),
                target: "nas01".to_owned(),
                command: "zpool status -x".to_owned(),
            }],
            step_count: 1,
            targets: vec!["nas01".to_owned()],
            created_by: "alex".to_owned(),
            created_unix: now - 86_400 * 14,
            last_run_id: Some("run-demo-1".to_owned()),
            last_run_unix: Some(now - 7_200),
            last_run_status: Some("succeeded".to_owned()),
            last_run_error: None,
        },
        SavedActionRecord {
            id: "act-demo-2".to_owned(),
            name: "Reload reverse proxy".to_owned(),
            description: "Tests nginx config and reloads workers".to_owned(),
            steps: vec![ActionStep {
                name: "Test and reload".to_owned(),
                target: "web01".to_owned(),
                command: "nginx -t && systemctl reload nginx".to_owned(),
            }],
            step_count: 1,
            targets: vec!["web01".to_owned()],
            created_by: "alex".to_owned(),
            created_unix: now - 86_400 * 10,
            last_run_id: Some("run-demo-2".to_owned()),
            last_run_unix: Some(now - 21_600),
            last_run_status: Some("succeeded".to_owned()),
            last_run_error: None,
        },
    ];
    let schedules = vec![
        ScheduleRecord {
            id: "sch-demo-1".to_owned(),
            name: "Nightly ZFS health check".to_owned(),
            cron_expr: "0 3 * * *".to_owned(),
            command: String::new(),
            action_id: Some("act-demo-1".to_owned()),
            targets: vec!["nas01".to_owned()],
            enabled: true,
            created_by: "alex".to_owned(),
            owner_user_id: None,
            created_by_key_id: None,
            created_unix: now - 86_400 * 14,
            last_run_unix: Some(now - 28_800),
            next_run_unix: Some(now + 57_600),
            last_run_status: Some("succeeded".to_owned()),
            last_error: None,
        },
        ScheduleRecord {
            id: "sch-demo-2".to_owned(),
            name: "Weekly Docker image cleanup".to_owned(),
            cron_expr: "0 4 * * 0".to_owned(),
            command: "docker image prune -f".to_owned(),
            action_id: None,
            targets: vec!["docker01".to_owned(), "media01".to_owned()],
            enabled: true,
            created_by: "alex".to_owned(),
            owner_user_id: None,
            created_by_key_id: None,
            created_unix: now - 86_400 * 12,
            last_run_unix: Some(now - 172_800),
            next_run_unix: Some(now + 432_000),
            last_run_status: Some("succeeded".to_owned()),
            last_error: None,
        },
    ];
    let webhooks = vec![WebhookRecord {
        id: "wh-demo-1".to_owned(),
        name: "Ops Chat Alerts".to_owned(),
        url: "https://hooks.example.test/labtether/alerts".to_owned(),
        events: vec!["alert.firing".to_owned(), "alert.resolved".to_owned()],
        has_secret: true,
        enabled: true,
        created_by: "alex".to_owned(),
        owner_user_id: None,
        created_by_key_id: None,
        created_unix: now - 86_400 * 20,
        last_triggered_unix: Some(now - 5_400),
        last_delivery: None,
    }];
    let update_plans = vec![UpdatePlanRecord {
        id: "plan-demo-1".to_owned(),
        name: "Monthly Linux security updates".to_owned(),
        targets: vec![
            "pve01".to_owned(),
            "docker01".to_owned(),
            "web01".to_owned(),
            "pi01".to_owned(),
        ],
        scopes: vec!["os_packages".to_owned()],
        notes: "Patch OpenSSL and curl packages during maintenance window.".to_owned(),
        status: "approved".to_owned(),
        created_unix: now - 43_200,
        results: Vec::new(),
    }];
    state
        .fleet()
        .seed_demo_data(groups, services, actions, schedules, webhooks, update_plans);

    let edges = vec![
        Edge::new("web01".to_owned(), "docker01".to_owned(), "connects_to"),
        Edge::new("docker01".to_owned(), "nas01".to_owned(), "depends_on"),
        Edge::new("media01".to_owned(), "nas01".to_owned(), "depends_on"),
        Edge::new("web01".to_owned(), "pi01".to_owned(), "depends_on"),
        Edge::new("pve01".to_owned(), "nas01".to_owned(), "replicates_to"),
    ];
    state.fleet().seed_demo_edges(edges);
}

pub(super) async fn seed_web_and_checks(state: &AppState, now: i64) {
    let web_services = vec![
        ServiceSummary {
            id: "web-demo-pve".to_owned(),
            name: "Proxmox VE".to_owned(),
            category: "infrastructure".to_owned(),
            status: "healthy".to_owned(),
            host_asset_id: "pve01".to_owned(),
            url: Some("https://192.0.2.10:8006".to_owned()),
        },
        ServiceSummary {
            id: "web-demo-nas".to_owned(),
            name: "TrueNAS".to_owned(),
            category: "storage".to_owned(),
            status: "healthy".to_owned(),
            host_asset_id: "nas01".to_owned(),
            url: Some("https://192.0.2.20".to_owned()),
        },
        ServiceSummary {
            id: "web-demo-grafana".to_owned(),
            name: "Grafana".to_owned(),
            category: "monitoring".to_owned(),
            status: "healthy".to_owned(),
            host_asset_id: "docker01".to_owned(),
            url: Some("https://grafana.example.test".to_owned()),
        },
        ServiceSummary {
            id: "web-demo-jellyfin".to_owned(),
            name: "Jellyfin".to_owned(),
            category: "media".to_owned(),
            status: "healthy".to_owned(),
            host_asset_id: "media01".to_owned(),
            url: Some("https://media.example.test".to_owned()),
        },
        ServiceSummary {
            id: "web-demo-pihole".to_owned(),
            name: "Pi-hole".to_owned(),
            category: "network".to_owned(),
            status: "healthy".to_owned(),
            host_asset_id: "pi01".to_owned(),
            url: Some("https://dns.example.test/admin".to_owned()),
        },
    ];
    state.v2_compat().set_web_services(web_services);

    let checks = vec![
        HealthCheckSummary {
            id: "chk-demo-1".to_owned(),
            name: "Reverse Proxy HTTPS".to_owned(),
            check_type: "http".to_owned(),
            target: "https://web01.example.test/healthz".to_owned(),
            interval_seconds: 60,
            enabled: true,
            last_status: Some("up".to_owned()),
            last_run_unix: Some(now - 25),
        },
        HealthCheckSummary {
            id: "chk-demo-2".to_owned(),
            name: "Grafana Dashboard".to_owned(),
            check_type: "http".to_owned(),
            target: "https://grafana.example.test/api/health".to_owned(),
            interval_seconds: 60,
            enabled: true,
            last_status: Some("up".to_owned()),
            last_run_unix: Some(now - 20),
        },
        HealthCheckSummary {
            id: "chk-demo-3".to_owned(),
            name: "Jellyfin Media".to_owned(),
            check_type: "http".to_owned(),
            target: "https://media.example.test/health".to_owned(),
            interval_seconds: 60,
            enabled: true,
            last_status: Some("up".to_owned()),
            last_run_unix: Some(now - 18),
        },
        HealthCheckSummary {
            id: "chk-demo-4".to_owned(),
            name: "Pi-hole DNS".to_owned(),
            check_type: "tcp".to_owned(),
            target: "192.0.2.50:53".to_owned(),
            interval_seconds: 30,
            enabled: true,
            last_status: Some("up".to_owned()),
            last_run_unix: Some(now - 12),
        },
    ];
    state.v2_compat().set_synthetic_checks(checks.clone());
    for (idx, check) in checks.iter().enumerate() {
        let _ = state
            .v2_compat()
            .save_check_result(
                check,
                CheckResult {
                    up: true,
                    latency_ms: Some(9 + (idx as i64) * 5),
                    error: None,
                    checked_unix: now - 15,
                },
            )
            .await;
    }
}
