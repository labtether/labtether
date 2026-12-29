//! Large-fleet GPUI startup, page-switch, chart, and interaction performance benchmarks.
//!
//! Run in release mode to inspect exact millisecond timings against the <=20ms startup
//! and <=8ms (120 Hz) interaction/render budgets:
//! `cargo test --release -p labtether-ui-desktop --test desktop_suite perf_budget -- --nocapture`

use std::collections::BTreeMap;
use std::time::Instant;

use gpui::{TestAppContext, px, size};
use labtether_client_core::consoles::{ConsoleKind, ConsoleRecord};
use labtether_client_core::device_details::MetricHistoryRecord;
use labtether_client_core::{AlertSummary, NodeSummary};
use labtether_ui_desktop::DesktopShell;
use labtether_ui_state::{
    AlertRuleItem, ApiKeyItem, AuditLogItem, AuditOutcome, ContainerItem, ContainerStatus,
    DesktopState, DevicePart, DeviceView, EnrollmentTokenItem, GroupItem, HistoryWindow, LogRow,
    NodeMetrics, NodeRecord, Page, PaletteUiEvent, PartContent, Rights, SignInKind,
};

const WINDOW_W: f32 = 1280.0;
const WINDOW_H: f32 = 820.0;

fn large_fleet_state() -> DesktopState {
    let mut state = DesktopState::default();
    state.mark_connected(1_798_500_000);
    state.lists_loaded = true;
    state.rights = Some(Rights {
        user_id: "usr-admin".to_owned(),
        role: "admin".to_owned(),
        kind: SignInKind::HubToken,
        scopes: vec!["*".to_owned()],
    });

    let nodes: Vec<NodeRecord> = (0..200)
        .map(|i| {
            let mut rec = NodeRecord::from(NodeSummary {
                asset_id: format!("node-{i:03}"),
                name: format!("server-{i:03}"),
                status: if i % 15 == 0 { "degraded" } else { "online" }.to_owned(),
                platform: if i % 3 == 0 { "linux" } else { "macos" }.to_owned(),
                capabilities: vec![
                    "exec".to_owned(),
                    "terminal".to_owned(),
                    "files".to_owned(),
                    "remote_view".to_owned(),
                ],
                last_seen_unix: 1_798_499_995,
            });
            rec.connected = true;
            rec.metrics = Some(NodeMetrics {
                cpu_percent: Some(32.5),
                memory_percent: Some(61.0),
                disk_percent: Some(48.0),
                network_rx_bytes_per_sec: Some(12_500_000.0),
                network_tx_bytes_per_sec: Some(8_400_000.0),
                temperature_celsius: Some(46.0),
                ..NodeMetrics::default()
            });
            rec
        })
        .collect();
    state.set_nodes(nodes);

    state.set_alerts(
        (0..80)
            .map(|i| AlertSummary {
                asset_id: format!("node-{i:03}"),
                asset_name: format!("server-{i:03}"),
                summary: format!("High disk latency on nvme{i}"),
                active: true,
                acknowledged: i >= 40,
                updated_unix: 1_798_499_900 - i as i64,
            })
            .collect(),
    );

    state.infra.set_containers(
        (0..500)
            .map(|i| ContainerItem {
                id: format!("ctr-{i:04}"),
                name: format!("svc-{i:04}"),
                host_id: format!("node-{:03}", i % 20),
                host_name: format!("server-{:03}", i % 20),
                image: format!("ghcr.io/demo/svc:{i}"),
                status: ContainerStatus::Running,
                detail: "Up 12 days".to_owned(),
                ..ContainerItem::default()
            })
            .collect(),
    );

    state.infra.set_groups(vec![GroupItem {
        id: "grp-all".to_owned(),
        name: "All Servers".to_owned(),
        description: "Full homelab cluster".to_owned(),
        member_ids: (0..200).map(|i| format!("node-{i:03}")).collect(),
        windows: Vec::new(),
        version: "v1".to_owned(),
    }]);
    state.infra.selected_group_id = Some("grp-all".to_owned());

    state.access.logs.set_rows(
        (0..1_000)
            .map(|i| LogRow {
                id: format!("log-{i:04}"),
                asset_id: format!("node-{:03}", i % 200),
                asset_name: format!("server-{:03}", i % 200),
                source: "systemd".to_owned(),
                level: if i % 10 == 0 { "error" } else { "info" }.to_owned(),
                message: format!("pool tank scrub checkpoint {i} completed cleanly"),
                recorded_unix: 1_798_499_000 + i as i64,
            })
            .collect(),
    );

    state.admin.set_audit_logs(
        (0..500)
            .map(|i| AuditLogItem {
                id: format!("aud-{i:04}"),
                timestamp_unix: 1_798_499_000 + i as i64,
                actor: "usr-admin".to_owned(),
                event: "command.exec".to_owned(),
                target: format!("node-{:03}", i % 200),
                outcome: Some(AuditOutcome::Allowed),
                summary: format!("ran check #{i}"),
            })
            .collect(),
    );

    state.automation.set_alert_rules(
        (0..30)
            .map(|i| AlertRuleItem {
                id: format!("rule-{i:02}"),
                name: format!("CPU high #{i}"),
                enabled: true,
                ..AlertRuleItem::default()
            })
            .collect(),
    );

    state.admin.set_api_keys(
        (0..50)
            .map(|i| ApiKeyItem {
                id: format!("key-{i:02}"),
                name: format!("Key {i}"),
                role: "operator".to_owned(),
                created_unix: Some(1_798_000_000),
                ..ApiKeyItem::default()
            })
            .collect(),
    );
    state.admin.set_enrollment_tokens(
        (0..100)
            .map(|i| EnrollmentTokenItem {
                id: format!("tok-{i:03}"),
                label: format!("Rack token {i}"),
                expires_unix: 1_799_000_000,
                used_unix: None,
                used_by: None,
                revoked: false,
            })
            .collect(),
    );
    state.admin.consoles = (0..10)
        .map(|i| ConsoleRecord {
            id: format!("con-{i:02}"),
            kind: ConsoleKind::IpmiSol,
            name: format!("Rack BMC {i:02}"),
            asset_id: Some(format!("node-{i:03}")),
            host: format!("192.0.2.{}", 10 + i),
            port: 623,
            username: "admin".to_owned(),
            cipher_suite: 17,
            device_path: String::new(),
            baud_rate: 0,
            created_by: "admin".to_owned(),
            created_unix: 1_798_000_000,
            version: "v1".to_owned(),
        })
        .collect();

    state
}

fn heavy_metrics_history() -> MetricHistoryRecord {
    let mut series = BTreeMap::new();
    for (idx, name) in [
        "cpu_percent",
        "memory_percent",
        "disk_percent",
        "network_rx_bytes_per_sec",
        "network_tx_bytes_per_sec",
        "temperature_celsius",
    ]
    .into_iter()
    .enumerate()
    {
        let offset = idx as f64;
        let pts: Vec<(i64, f64)> = (0..1_440)
            .map(|i| {
                (
                    1_798_413_600 + (i as i64) * 60,
                    ((i as f64 * 0.05 + offset).sin() * 40.0 + 50.0).clamp(0.0, 100.0),
                )
            })
            .collect();
        series.insert(name.to_owned(), pts);
    }
    MetricHistoryRecord {
        window: "24h".to_owned(),
        from_unix: 1_798_413_600,
        to_unix: 1_798_500_000,
        step_secs: 60,
        series,
    }
}

/// Risk: cold DesktopShell startup or heavy-fleet page switches / chart repaints / searches regress
/// past interactive frame budgets.
#[gpui::test]
fn gpui_startup_and_large_fleet_frame_timings(cx: &mut TestAppContext) {
    // 1. Cold startup + first frame draw.
    let t0 = Instant::now();
    let (view, vcx) =
        cx.add_window_view(|window, cx| DesktopShell::new(large_fleet_state(), window, cx));
    vcx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    vcx.run_until_parked();
    let startup_ms = t0.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[perf] startup + first frame (large fleet): {startup_ms:.2} ms");

    // 2. Page switching across all 19 pages.
    let mut worst_page = (Page::Dashboard, 0.0_f64);
    for page in Page::ALL {
        let start = Instant::now();
        view.update(vcx, |shell, cx| {
            shell.update_state(|state| state.select_page(page), cx);
        });
        vcx.run_until_parked();
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        eprintln!("[perf] switch -> {:14}: {ms:.2} ms", page.slug());
        if ms > worst_page.1 {
            worst_page = (page, ms);
        }
    }
    eprintln!(
        "[perf] worst page switch: {:?} ({:.2} ms)",
        worst_page.0, worst_page.1
    );

    // 3. Device Overview with 6 x 1,440-point charts (initial + 5 repaints).
    let t_chart_first = Instant::now();
    view.update(vcx, |shell, cx| {
        shell.update_state(
            |state| {
                state.select_page(Page::Devices);
                let mut dv = DeviceView::new("node-000");
                dv.part = DevicePart::Overview;
                dv.window = HistoryWindow::Day;
                dv.content = PartContent::History(heavy_metrics_history());
                state.device_view = Some(dv);
            },
            cx,
        );
    });
    vcx.run_until_parked();
    let chart_first_ms = t_chart_first.elapsed().as_secs_f64() * 1000.0;
    let mut chart_repaints = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        view.update(vcx, |_, cx| cx.notify());
        vcx.run_until_parked();
        chart_repaints.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let chart_avg_ms = chart_repaints.iter().sum::<f64>() / chart_repaints.len() as f64;
    eprintln!(
        "[perf] 6x1440pt charts: first={chart_first_ms:.2} ms, avg_repaint={chart_avg_ms:.2} ms"
    );

    // 4. Command palette open + search typing (200 devices + 19 pages).
    let t_pal = Instant::now();
    view.update(vcx, |shell, cx| {
        shell.update_state(
            |state| {
                state.palette_event(PaletteUiEvent::Open);
            },
            cx,
        );
    });
    vcx.run_until_parked();
    let pal_open_ms = t_pal.elapsed().as_secs_f64() * 1000.0;

    let t_type = Instant::now();
    for q in ["s", "se", "ser", "serv", "server-1", "server-19"] {
        view.update(vcx, |shell, cx| {
            shell.update_state(
                |state| {
                    state.palette_event(PaletteUiEvent::SetQuery(q.to_owned()));
                },
                cx,
            );
        });
        vcx.run_until_parked();
    }
    let pal_type_avg_ms = t_type.elapsed().as_secs_f64() * 1000.0 / 6.0;
    eprintln!("[perf] palette: open={pal_open_ms:.2} ms, avg_keystroke={pal_type_avg_ms:.2} ms");

    // 5. Log search filtering 1,000 rows per keystroke.
    view.update(vcx, |shell, cx| {
        shell.update_state(
            |state| {
                state.palette.close();
                state.select_page(Page::Logs);
            },
            cx,
        );
    });
    vcx.run_until_parked();
    let t_log = Instant::now();
    for q in ["c", "ch", "che", "check", "checkpoint 99"] {
        view.update(vcx, |shell, cx| {
            shell.update_state(
                |state| {
                    state.access.logs.set_query(q);
                },
                cx,
            );
        });
        vcx.run_until_parked();
    }
    let log_filter_avg_ms = t_log.elapsed().as_secs_f64() * 1000.0 / 5.0;
    eprintln!("[perf] logs filter (1,000 rows): avg_keystroke={log_filter_avg_ms:.2} ms");

    // 6. Docker container log search over 5,000 buffered lines (zero-alloc ASCII match).
    let mut docker_log = labtether_ui_state::docker::LogView::new(
        1,
        labtether_ui_state::docker::ContainerKey {
            host: "node-000".to_owned(),
            name: "svc-0000".to_owned(),
        },
        "ctr-0000".to_owned(),
        "server-000".to_owned(),
    );
    let log_lines: Vec<_> = (0..5_000)
        .map(|i| labtether_client_core::containers::LogLineRecord {
            time: format!(
                "2026-12-29T12:{:02}:{:02}.000000000Z",
                (i / 60) % 60,
                i % 60
            ),
            text: if i % 50 == 0 {
                format!("ERROR request timeout on upstream worker-{i}")
            } else {
                format!("INFO handled health probe #{i} in 0.4ms")
            },
            is_error: i % 50 == 0,
        })
        .collect();
    docker_log.push(0, log_lines);
    let t_dlog = Instant::now();
    for q in ["e", "er", "err", "error", "timeout", "worker-4950"] {
        docker_log.search(q);
    }
    let docker_log_avg_ms = t_dlog.elapsed().as_secs_f64() * 1000.0 / 6.0;
    assert_eq!(docker_log.shown_count(), 1);
    eprintln!("[perf] docker log search (5,000 lines): avg_keystroke={docker_log_avg_ms:.2} ms");
}
