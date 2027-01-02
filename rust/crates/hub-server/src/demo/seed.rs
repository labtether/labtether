//! In-memory sample homelab data seeding for read-only demo mode.

use std::collections::BTreeMap;
use std::f64::consts::TAU;
use std::sync::{Arc, PoisonError};

use labtether_hub_core::auth::Role;
use labtether_hub_core::operations::{CreateUpdatePlanRequest, RolloutStrategy, UpdateTargetState};
use labtether_hub_core::telemetry::{MetricPoint, TelemetryStore};
use labtether_hub_db::{StoredAsset, unix_now};
use labtether_protocol::HeartbeatData;

use crate::AppState;

use super::DEMO_USERNAME;
use super::device_data::DemoDeviceData;
use super::incident_data::{demo_audit_entries, demo_incidents, demo_recordings};
use super::infra_data::{DemoConnectorsData, demo_connections, demo_inventory};
use super::seed_alerts::seed_alerts_rules_logs;
use super::seed_fleet::{seed_fleet_and_topology, seed_web_and_checks};

struct DemoNodeSpec {
    id: &'static str,
    name: &'static str,
    platform: &'static str,
    device_type: &'static str,
    source: &'static str,
    capabilities: &'static [&'static str],
    cpu: f64,
    mem: f64,
    disk: f64,
    rx_mbps: f64,
    tx_mbps: f64,
    temp_c: f64,
}

const BASE_CAPS: &[&str] = &["telemetry", "disks", "network", "services", "packages"];
const DOCKER_CAPS: &[&str] = &[
    "telemetry",
    "disks",
    "network",
    "services",
    "packages",
    "docker",
    "stacks",
];
const MEDIA_CAPS: &[&str] = &[
    "telemetry",
    "disks",
    "network",
    "services",
    "packages",
    "docker",
];
const MAC_CAPS: &[&str] = &["telemetry", "disks", "network"];
const GUEST_CAPS: &[&str] = &["telemetry"];

const DEMO_NODES: &[DemoNodeSpec] = &[
    DemoNodeSpec {
        id: "pve01",
        name: "pve01",
        platform: "linux",
        device_type: "hypervisor",
        source: "agent",
        capabilities: BASE_CAPS,
        cpu: 34.0,
        mem: 68.0,
        disk: 46.0,
        rx_mbps: 18.0,
        tx_mbps: 12.0,
        temp_c: 47.0,
    },
    DemoNodeSpec {
        id: "nas01",
        name: "nas01",
        platform: "linux",
        device_type: "storage",
        source: "agent",
        capabilities: BASE_CAPS,
        cpu: 22.0,
        mem: 64.0,
        disk: 87.0,
        rx_mbps: 42.0,
        tx_mbps: 36.0,
        temp_c: 41.0,
    },
    DemoNodeSpec {
        id: "docker01",
        name: "docker01",
        platform: "linux",
        device_type: "server",
        source: "agent",
        capabilities: DOCKER_CAPS,
        cpu: 29.0,
        mem: 61.0,
        disk: 48.0,
        rx_mbps: 14.0,
        tx_mbps: 11.0,
        temp_c: 44.0,
    },
    DemoNodeSpec {
        id: "web01",
        name: "web01",
        platform: "linux",
        device_type: "server",
        source: "agent",
        capabilities: BASE_CAPS,
        cpu: 16.0,
        mem: 39.0,
        disk: 31.0,
        rx_mbps: 24.0,
        tx_mbps: 28.0,
        temp_c: 39.0,
    },
    DemoNodeSpec {
        id: "pi01",
        name: "pi01",
        platform: "linux",
        device_type: "sbc",
        source: "agent",
        capabilities: BASE_CAPS,
        cpu: 9.0,
        mem: 27.0,
        disk: 22.0,
        rx_mbps: 1.5,
        tx_mbps: 1.2,
        temp_c: 46.0,
    },
    DemoNodeSpec {
        id: "media01",
        name: "media01",
        platform: "linux",
        device_type: "server",
        source: "agent",
        capabilities: MEDIA_CAPS,
        cpu: 48.0,
        mem: 74.0,
        disk: 63.0,
        rx_mbps: 31.0,
        tx_mbps: 54.0,
        temp_c: 53.0,
    },
    DemoNodeSpec {
        id: "workstation01",
        name: "workstation01",
        platform: "macos",
        device_type: "workstation",
        source: "agent",
        capabilities: MAC_CAPS,
        cpu: 14.0,
        mem: 52.0,
        disk: 58.0,
        rx_mbps: 6.0,
        tx_mbps: 4.0,
        temp_c: 42.0,
    },
    DemoNodeSpec {
        id: "pve01-vm-101",
        name: "app-vm01",
        platform: "linux",
        device_type: "vm",
        source: "proxmox",
        capabilities: GUEST_CAPS,
        cpu: 18.0,
        mem: 50.0,
        disk: 28.0,
        rx_mbps: 5.0,
        tx_mbps: 4.0,
        temp_c: 0.0,
    },
    DemoNodeSpec {
        id: "pve01-lxc-201",
        name: "dns-lxc01",
        platform: "linux",
        device_type: "lxc",
        source: "proxmox",
        capabilities: GUEST_CAPS,
        cpu: 4.0,
        mem: 24.0,
        disk: 16.0,
        rx_mbps: 0.9,
        tx_mbps: 0.8,
        temp_c: 0.0,
    },
    DemoNodeSpec {
        id: "pve01-vm-102",
        name: "backup-vm01",
        platform: "linux",
        device_type: "vm",
        source: "proxmox",
        capabilities: GUEST_CAPS,
        cpu: 9.0,
        mem: 42.0,
        disk: 44.0,
        rx_mbps: 12.0,
        tx_mbps: 3.0,
        temp_c: 0.0,
    },
];

/// Populates every in-memory Hub store with neutral sample homelab data for demo mode.
pub(crate) async fn seed_demo_hub(state: &AppState, password: &str) -> Result<(), String> {
    let now = unix_now();
    seed_demo_user(state, password)?;
    seed_nodes_and_metrics(state, now).await?;
    seed_alerts_rules_logs(state, now).await?;
    seed_fleet_and_topology(state, now);
    seed_web_and_checks(state, now).await;
    seed_infra_and_incidents(state, now);
    state.audit().replace(demo_audit_entries(now));
    Ok(())
}

fn seed_demo_user(state: &AppState, password: &str) -> Result<(), String> {
    let auth = state.accounts().service();
    let exists = auth
        .list_users()
        .map_err(|e| e.to_string())?
        .into_iter()
        .any(|u| u.username == DEMO_USERNAME);
    if !exists {
        auth.create_user(DEMO_USERNAME, "Demo Viewer", Role::Viewer, password)
            .map_err(|e| format!("create demo user: {e}"))?;
    }
    Ok(())
}

async fn seed_nodes_and_metrics(state: &AppState, now: i64) -> Result<(), String> {
    for (idx, spec) in DEMO_NODES.iter().enumerate() {
        let asset = StoredAsset {
            asset_id: spec.id.to_owned(),
            name: spec.name.to_owned(),
            status: "online".to_owned(),
            platform: spec.platform.to_owned(),
            capabilities: spec.capabilities.iter().map(|c| (*c).to_owned()).collect(),
            last_seen_unix: now - 15,
            device_type: Some(spec.device_type.to_owned()),
            source: Some(spec.source.to_owned()),
            mac_address: None,
        };
        state
            .store()
            .upsert_asset(asset)
            .await
            .map_err(|e| e.to_string())?;
        record_snapshot(state, spec, now - 15, idx);
    }
    {
        let mut telemetry = state
            .telemetry()
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        for (idx, spec) in DEMO_NODES.iter().enumerate() {
            let phase_offset = (idx as f64) * 0.7;
            for step in (0..=288).rev() {
                let ts = now - (step as i64) * 300;
                ingest_wave_point(&mut telemetry, spec, ts, phase_offset);
            }
            for step in (1..=30).rev() {
                let ts = now - (step as i64) * 120;
                if step % 5 != 0 {
                    ingest_wave_point(&mut telemetry, spec, ts, phase_offset);
                }
            }
        }
    }
    let device_data = Arc::new(DemoDeviceData::sample());
    state.devices().set_demo_data(Arc::clone(&device_data));
    state.realtime().set_demo_data(device_data);
    Ok(())
}

fn record_snapshot(state: &AppState, spec: &DemoNodeSpec, ts: i64, idx: usize) {
    let wave = ((ts as f64 / 600.0) + (idx as f64) * 0.7).sin();
    let cpu = (spec.cpu + 6.0 * wave).clamp(2.0, 95.0);
    let mem = (spec.mem + 2.5 * wave).clamp(10.0, 96.0);
    let mut metadata = BTreeMap::new();
    if spec.source == "agent" {
        metadata.insert("agent_version".to_owned(), crate::VERSION.to_owned());
    }
    metadata.insert("cpu_percent".to_owned(), format!("{cpu:.1}"));
    metadata.insert("memory_percent".to_owned(), format!("{mem:.1}"));
    metadata.insert("disk_percent".to_owned(), format!("{:.1}", spec.disk));
    metadata.insert(
        "network_rx_bytes_per_sec".to_owned(),
        format!("{:.0}", spec.rx_mbps * 125_000.0),
    );
    metadata.insert(
        "network_tx_bytes_per_sec".to_owned(),
        format!("{:.0}", spec.tx_mbps * 125_000.0),
    );
    if spec.temp_c > 0.0 {
        metadata.insert(
            "temp_celsius".to_owned(),
            format!("{:.1}", spec.temp_c + 1.5 * wave),
        );
    }
    let hb = HeartbeatData {
        asset_id: spec.id.to_owned(),
        name: spec.name.to_owned(),
        status: "online".to_owned(),
        platform: spec.platform.to_owned(),
        metadata,
        ..HeartbeatData::default()
    };
    state.engine().details().record(spec.id, &hb, ts);
}

fn ingest_wave_point(store: &mut TelemetryStore, spec: &DemoNodeSpec, ts: i64, offset: f64) {
    let phase = TAU * ((ts % 3600) as f64 / 3600.0) + offset;
    let slow = TAU * ((ts % 86_400) as f64 / 86_400.0) + offset;
    let cpu = (spec.cpu + 7.5 * phase.sin() + 4.0 * slow.cos()).clamp(2.0, 95.0);
    let mem = (spec.mem + 3.0 * slow.sin()).clamp(10.0, 96.0);
    let disk = (spec.disk + 0.4 * slow.cos()).clamp(5.0, 98.0);
    let rx = ((spec.rx_mbps + spec.rx_mbps * 0.35 * phase.cos().abs()) * 125_000.0).max(1_000.0);
    let tx = ((spec.tx_mbps + spec.tx_mbps * 0.30 * phase.sin().abs()) * 125_000.0).max(1_000.0);
    for (metric, value) in [
        ("cpu_percent", cpu),
        ("memory_percent", mem),
        ("disk_percent", disk),
        ("network_rx_bytes_per_sec", rx),
        ("network_tx_bytes_per_sec", tx),
    ] {
        let _ = store.ingest(MetricPoint {
            asset_id: spec.id.to_owned(),
            metric: metric.to_owned(),
            value,
            recorded_unix: ts,
        });
    }
    if spec.temp_c > 0.0 {
        let _ = store.ingest(MetricPoint {
            asset_id: spec.id.to_owned(),
            metric: "temperature_celsius".to_owned(),
            value: (spec.temp_c + 2.0 * phase.sin()).clamp(25.0, 85.0),
            recorded_unix: ts,
        });
    }
}

/// Refreshes demo node heartbeats and appends one telemetry tick per node.
pub(crate) async fn refresh_demo_pulse(state: &AppState, now: i64) {
    for (idx, spec) in DEMO_NODES.iter().enumerate() {
        let asset = StoredAsset {
            asset_id: spec.id.to_owned(),
            name: spec.name.to_owned(),
            status: "online".to_owned(),
            platform: spec.platform.to_owned(),
            capabilities: spec.capabilities.iter().map(|c| (*c).to_owned()).collect(),
            last_seen_unix: now,
            device_type: Some(spec.device_type.to_owned()),
            source: Some(spec.source.to_owned()),
            mac_address: None,
        };
        let _ = state.store().upsert_asset(asset).await;
        record_snapshot(state, spec, now, idx);
    }
    let mut telemetry = state
        .telemetry()
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    for (idx, spec) in DEMO_NODES.iter().enumerate() {
        ingest_wave_point(&mut telemetry, spec, now, (idx as f64) * 0.7);
    }
}

fn seed_infra_and_incidents(state: &AppState, now: i64) {
    state
        .connectors()
        .set_demo_data(DemoConnectorsData::sample(now));
    state
        .collector()
        .inventory()
        .set_demo_records(demo_connections(now));
    for (id, found) in demo_inventory(now) {
        state.collector().inventory().put(id, found);
    }
    state.incidents().seed_demo_incidents(demo_incidents(now));
    state.recordings().set_demo_records(demo_recordings(now));

    let mut updates = state
        .ops_control()
        .updates()
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let plan_id = updates
        .create_plan(
            CreateUpdatePlanRequest {
                plan_id: "rollout-demo-1".to_owned(),
                name: "Linux agent security rollout".to_owned(),
                strategy: RolloutStrategy::Canary,
                target_assets: vec![
                    "pi01".to_owned(),
                    "web01".to_owned(),
                    "docker01".to_owned(),
                    "pve01".to_owned(),
                ],
                batch_size: 2,
                failure_threshold: 1,
                scopes: vec!["os_packages".to_owned()],
                dry_run: false,
                created_by: "alex".to_owned(),
            },
            now - 3_600,
        )
        .ok()
        .map(|plan| plan.plan_id.clone());
    if let Some(plan_id) = plan_id {
        let _ = updates.start_target(&plan_id, "pi01", now - 1_800);
        let _ = updates.record_target_result(
            &plan_id,
            "pi01",
            UpdateTargetState::Succeeded,
            "3 packages updated",
            now - 1_200,
        );
    }
}
