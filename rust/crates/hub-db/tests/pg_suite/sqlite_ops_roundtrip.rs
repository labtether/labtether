//! SQLite integration tests for device incidents, session recordings, telemetry,
//! device history averages, synthetic checks, audit chain, service catalog,
//! update rollouts, power requests, runtime settings, and v2 snapshot restore.

use serde_json::json;

use labtether_hub_db::pg_incidents::{PgDeviceIncidents, PgIncidentDocument};
use labtether_hub_db::pg_recordings::{PgRecording, PgRecordings};
use labtether_hub_db::pg_telemetry_ops::{
    PgLogEntryRow, PgPowerRequestRow, PgRuntimeSettingRow, PgServiceCatalogRow,
    PgSyntheticCheckRow, PgTelemetryOpsRepo, PgUpdatePlanProgress, PgUpdatePlanRow,
    PgUpdateTargetRow,
};
use labtether_hub_db::{DbPool, HubStore, SqliteStore, StoredAsset};

#[tokio::test]
async fn sqlite_incidents_recordings_and_telemetry_ops_round_trip() {
    let store = SqliteStore::in_memory().await.expect("sqlite in-memory");
    let pool: DbPool = store.pool().clone().into();
    let now = 1_770_200_000;

    for (id, name) in [("node-01", "nas01"), ("node-02", "nas02")] {
        store
            .upsert_asset(StoredAsset {
                asset_id: id.to_owned(),
                name: name.to_owned(),
                status: "online".to_owned(),
                platform: "linux".to_owned(),
                capabilities: vec!["shell".to_owned()],
                last_seen_unix: now,
                device_type: Some("server".to_owned()),
                source: Some("agent".to_owned()),
                mac_address: None,
            })
            .await
            .expect("seed asset");
    }

    // Device incidents & session recordings
    let incidents = PgDeviceIncidents::new(pool.clone());
    incidents
        .save(PgIncidentDocument {
            id: "dinc-01".to_owned(),
            status: "open".to_owned(),
            opened_unix: now,
            updated_unix: now,
            data: json!({"id": "dinc-01", "title": "Reboot loop"}),
        })
        .await
        .expect("save device incident");
    assert_eq!(incidents.list().await.expect("list incidents").len(), 1);

    let recs = PgRecordings::new(pool.clone());
    recs.insert(&PgRecording {
        id: "rec-01".to_owned(),
        kind: "terminal".to_owned(),
        asset_id: "node-01".to_owned(),
        asset_name: "nas01".to_owned(),
        actor: "admin".to_owned(),
        started_unix: now,
        duration_ms: 0,
        bytes: 0,
        parts: 0,
        end_reason: String::new(),
    })
    .await
    .expect("insert recording");
    recs.add_part("rec-01", 0, b"hello", 5)
        .await
        .expect("add part");
    recs.end("rec-01", "closed", 1200)
        .await
        .expect("end recording");
    assert_eq!(
        recs.part("rec-01", 0).await.expect("get part").as_deref(),
        Some(b"hello".as_slice())
    );

    // Telemetry, device history, synthetic, audit chain
    let ops = PgTelemetryOpsRepo::new(pool);
    ops.insert_metric_point("node-01", "cpu_pct", 42.5, now)
        .await
        .expect("insert metric");
    ops.insert_metric_points(&[("node-01".to_owned(), "cpu_pct", 57.5, now + 30)])
        .await
        .expect("batch metrics");
    let avgs = ops
        .average_metric_points("node-01", &["cpu_pct"], now, 60)
        .await
        .expect("average metrics");
    assert_eq!(avgs.len(), 1);
    assert!((avgs[0].value - 50.0).abs() < 0.01);

    let line = PgLogEntryRow {
        id: 0,
        asset_id: "node-01".to_owned(),
        source: "systemd".to_owned(),
        level: "info".to_owned(),
        message: "started".to_owned(),
        recorded_unix: now,
    };
    ops.insert_log_entries(&[line.clone(), line])
        .await
        .expect("insert logs");
    let lines = ops.query_logs(None, None, 10).await.expect("logs");
    assert_eq!(lines.len(), 2);
    ops.upsert_synthetic_check(&PgSyntheticCheckRow {
        id: "syn-01".to_owned(),
        name: "Web".to_owned(),
        kind: "http".to_owned(),
        target: "https://example.com".to_owned(),
        interval_secs: 60,
        timeout_ms: 5000,
        enabled: true,
    })
    .await
    .expect("upsert synth");
    ops.insert_synthetic_result("syn-01", true, Some(12.3), "200 OK", now)
        .await
        .expect("insert synth res");
    ops.append_audit_chain(
        "admin",
        "asset.restart",
        "node-01",
        "ok",
        "clean",
        now,
        &"0".repeat(64),
        &"a".repeat(64),
    )
    .await
    .expect("append audit");
    assert_eq!(
        incidents
            .audit_of_devices(
                &["node-01".to_owned()],
                &["nas01".to_owned()],
                now - 10,
                now + 10,
                10,
            )
            .await
            .expect("audit of devices")
            .len(),
        1
    );

    // Service catalog, update plans, rollout targets, power, runtime settings
    ops.upsert_service(&PgServiceCatalogRow {
        service_id: "svc-01".to_owned(),
        name: "Metrics".to_owned(),
        category: "monitoring".to_owned(),
        asset_id: Some("node-01".to_owned()),
        group_name: "Storage".to_owned(),
        endpoint_url: "http://192.0.2.10:9090".to_owned(),
        port: Some(9090),
        health_path: "/health".to_owned(),
        health_status: "healthy".to_owned(),
        last_checked_unix: Some(now),
        tags: vec!["ops".to_owned()],
        created_unix: now,
        updated_unix: now,
    })
    .await
    .expect("upsert service");
    ops.upsert_update_plan(&PgUpdatePlanRow {
        plan_id: "plan-01".to_owned(),
        name: "Monthly".to_owned(),
        strategy: "canary".to_owned(),
        batch_size: 1,
        failure_threshold: 1,
        status: "running".to_owned(),
        halt_reason: String::new(),
        scopes: vec!["os_packages".to_owned()],
        dry_run: false,
        created_by: "admin".to_owned(),
        created_unix: now,
        updated_unix: now,
        completed_unix: None,
    })
    .await
    .expect("upsert plan");
    ops.set_update_plan_progress(&PgUpdatePlanProgress {
        plan_id: "plan-01".to_owned(),
        plan_state: "running".to_owned(),
        plan_targets: json!(["node-01"]),
        plan_results: json!([]),
    })
    .await
    .expect("set plan progress");
    ops.save_update_targets(
        "plan-01",
        &[PgUpdateTargetRow {
            plan_id: "plan-01".to_owned(),
            asset_id: "node-01".to_owned(),
            stage_index: 0,
            state: "pending".to_owned(),
            summary: "queued".to_owned(),
            updated_unix: now,
        }],
    )
    .await
    .expect("save rollout targets");
    ops.insert_power_request(&PgPowerRequestRow {
        request_id: "pwr-01".to_owned(),
        asset_id: "node-02".to_owned(),
        action: "wake".to_owned(),
        status: "dispatched".to_owned(),
        actor_id: "admin".to_owned(),
        reason: "startup".to_owned(),
        mac_address: Some("02:00:00:00:00:01".to_owned()),
        created_unix: now,
        updated_unix: now,
    })
    .await
    .expect("insert power");
    ops.upsert_runtime_setting(&PgRuntimeSettingRow {
        setting_key: "retention_days".to_owned(),
        value_type: "integer".to_owned(),
        value_json: json!(30),
        source: "ui".to_owned(),
        updated_by: "admin".to_owned(),
        updated_unix: now,
    })
    .await
    .expect("upsert setting");

    let snap = store.export_snapshot().await.expect("export snapshot");
    let target = SqliteStore::in_memory().await.expect("target sqlite");
    target
        .restore_snapshot(snap)
        .await
        .expect("restore snapshot");

    let t_pool: DbPool = target.pool().clone().into();
    // Session recordings are intentionally excluded from JSON snapshots.
    assert_eq!(
        PgRecordings::new(t_pool.clone())
            .part("rec-01", 0)
            .await
            .expect("t rec part"),
        None
    );
    assert_eq!(
        PgDeviceIncidents::new(t_pool.clone())
            .list()
            .await
            .expect("t incidents")
            .len(),
        1
    );
    let t_ops = PgTelemetryOpsRepo::new(t_pool);
    assert_eq!(
        t_ops
            .query_metric_points("node-01", "cpu_pct", now, 10)
            .await
            .expect("t metrics")
            .len(),
        2
    );
    assert_eq!(t_ops.list_update_targets().await.expect("targets").len(), 1);
    assert_eq!(
        t_ops.list_runtime_settings().await.expect("settings").len(),
        1
    );
    assert_eq!(t_ops.list_services().await.expect("services").len(), 1);
}
