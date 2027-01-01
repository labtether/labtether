//! Live PostgreSQL round-trip integration test for migrations 0007 and 0008 repositories.

use labtether_hub_db::pg_telemetry_ops::{
    PgLogEntryRow, PgPowerRequestRow, PgRuntimeSettingRow, PgServiceCatalogRow,
    PgSyntheticCheckRow, PgTelemetryOpsError, PgTelemetryOpsRepo, PgUpdatePlanRow,
};
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_db::{HubStore, StoredAsset};
use serde_json::json;
use sqlx::Postgres;
use sqlx::types::Json;

/// Risk: column mismatches, JSONB encoding bugs, CHECK constraint drift, or broken pruning queries
/// across migrations 0007 and 0008 would only surface against a real PostgreSQL instance.
#[tokio::test]
async fn postgres_telemetry_logs_audit_and_ops_round_trip() {
    let Some(db) = TestPgDb::from_env("telemetry_ops")
        .await
        .expect("create isolated test db")
    else {
        eprintln!("skipping telemetry_ops_roundtrip: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let pool = db.pool().clone();
    let repo = PgTelemetryOpsRepo::new(pool.clone());

    db.store()
        .upsert_asset(StoredAsset {
            asset_id: "node-01".to_owned(),
            name: "nas01".to_owned(),
            status: "online".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["docker".to_owned()],
            last_seen_unix: 1_700_000_000,
            ..StoredAsset::default()
        })
        .await
        .expect("seed asset");

    verify_metrics(&repo).await;
    verify_device_history(&repo).await;
    verify_logs(&repo).await;
    verify_synthetics(&repo).await;
    verify_audit_chain(&repo).await;
    verify_ops(&repo).await;
    verify_db_check_constraints(&pool).await;

    db.cleanup().await;
}

async fn verify_metrics(repo: &PgTelemetryOpsRepo) {
    assert!(matches!(
        repo.insert_metric_point("node-01", "cpu_pct", f64::NAN, 100)
            .await,
        Err(PgTelemetryOpsError::InvalidInput { field: "value", .. })
    ));
    assert!(matches!(
        repo.insert_metric_point("node-01", "cpu_pct", f64::INFINITY, 100)
            .await,
        Err(PgTelemetryOpsError::InvalidInput { field: "value", .. })
    ));

    let p1 = repo
        .insert_metric_point("node-01", "cpu_pct", 12.5, 100)
        .await
        .expect("insert old metric");
    let p2 = repo
        .insert_metric_point("node-01", "cpu_pct", 42.0, 200)
        .await
        .expect("insert newer metric");
    let p3 = repo
        .insert_metric_point("node-01", "cpu_pct", 55.25, 250)
        .await
        .expect("insert newest metric");
    repo.insert_metric_point("node-01", "mem_pct", 60.0, 250)
        .await
        .expect("insert other metric");

    let queried = repo
        .query_metric_points("node-01", "cpu_pct", 150, 2)
        .await
        .expect("query metrics");
    assert_eq!(queried, vec![p3.clone(), p2.clone()]);

    let pruned = repo
        .prune_metrics_before(200)
        .await
        .expect("prune old metrics");
    assert_eq!(pruned, 1);

    let remaining = repo
        .query_metric_points("node-01", "cpu_pct", 0, 10)
        .await
        .expect("query remaining metrics");
    assert_eq!(remaining, vec![p3, p2]);
    assert!(p1.id > 0);
}

/// Risk: a chart mixes devices or steps, or the one-day limit deletes points of other kinds.
async fn verify_device_history(repo: &PgTelemetryOpsRepo) {
    let point =
        |asset: &str, metric: &'static str, value, at| (asset.to_owned(), metric, value, at);
    repo.insert_metric_points(&[
        point("nas01", "cpu_percent", 10.0, 1_200),
        point("nas01", "cpu_percent", 20.0, 1_260),
        point("nas01", "cpu_percent", 50.0, 1_500),
        point("nas02", "cpu_percent", 99.0, 1_260),
        point("nas01", "kept_elsewhere", 1.0, 1_200),
    ])
    .await
    .expect("insert many");
    let averages = repo
        .average_metric_points("nas01", &["cpu_percent", "disk_percent"], 1_200, 300)
        .await
        .expect("average");
    let averages: Vec<_> = averages
        .iter()
        .map(|row| (row.at_unix, row.value))
        .collect();
    assert_eq!(averages, [(1_200, 15.0), (1_500, 50.0)]);

    let pruned = repo.prune_metric_points(&["cpu_percent"], 1_500).await;
    assert_eq!(pruned.expect("prune"), 3);
    let kept = repo.query_metric_points("nas01", "kept_elsewhere", 0, 10);
    assert_eq!(kept.await.expect("query").len(), 1);
    repo.prune_metrics_before(2_000).await.expect("clean");
}

async fn verify_logs(repo: &PgTelemetryOpsRepo) {
    let line = |asset: &str, source: &str, level: &str, message: &str, at: i64| PgLogEntryRow {
        id: 0,
        asset_id: asset.to_owned(),
        source: source.to_owned(),
        level: level.to_owned(),
        message: message.to_owned(),
        recorded_unix: at,
    };
    let good = line("node-01", "agent", "warn", "disk high", 200);
    let bad = line("node-01", "agent", "fatal", "bad level", 100);
    assert!(matches!(
        repo.insert_log_entries(&[good.clone(), bad]).await,
        Err(PgTelemetryOpsError::InvalidInput { field: "level", .. })
    ));
    repo.insert_log_entries(&[
        line("", "hub", "info", "started", 100),
        good,
        line("node-01", "agent", "error", "smart fail", 300),
    ])
    .await
    .expect("insert logs");
    let all = repo.query_logs(None, None, 10).await.expect("all logs");
    let messages: Vec<&str> = all.iter().map(|row| row.message.as_str()).collect();
    assert_eq!(messages, ["smart fail", "disk high", "started"]);
    let [node_err, node_warn, hub_info] = <[PgLogEntryRow; 3]>::try_from(all).expect("3 logs");

    assert_eq!(
        repo.query_logs(Some("node-01"), None, 10)
            .await
            .expect("logs by asset"),
        vec![node_err.clone(), node_warn.clone()]
    );
    assert_eq!(
        repo.query_logs(None, Some("warn"), 10)
            .await
            .expect("logs by level"),
        vec![node_warn.clone()]
    );
    assert_eq!(
        repo.query_logs(Some(""), Some("info"), 10)
            .await
            .expect("hub logs"),
        vec![hub_info]
    );
    assert_eq!(
        repo.query_logs(None, None, 1).await.expect("limited logs"),
        vec![node_err.clone()]
    );

    assert_eq!(repo.prune_logs_before(200).await.expect("prune logs"), 1);
    assert_eq!(
        repo.query_logs(None, None, 10)
            .await
            .expect("remaining logs"),
        vec![node_err, node_warn]
    );
}

async fn verify_synthetics(repo: &PgTelemetryOpsRepo) {
    let bad_check = PgSyntheticCheckRow {
        id: "chk-bad".to_owned(),
        name: "bad".to_owned(),
        kind: "icmp".to_owned(),
        target: "192.0.2.10".to_owned(),
        interval_secs: 30,
        timeout_ms: 1000,
        enabled: true,
    };
    assert!(matches!(
        repo.upsert_synthetic_check(&bad_check).await,
        Err(PgTelemetryOpsError::InvalidInput { field: "kind", .. })
    ));

    let check_initial = PgSyntheticCheckRow {
        id: "chk-http".to_owned(),
        name: "Grafana".to_owned(),
        kind: "http".to_owned(),
        target: "https://grafana.example.com/healthz".to_owned(),
        interval_secs: 60,
        timeout_ms: 3000,
        enabled: true,
    };
    repo.upsert_synthetic_check(&check_initial)
        .await
        .expect("insert synthetic check");

    let check_updated = PgSyntheticCheckRow {
        interval_secs: 30,
        enabled: false,
        ..check_initial
    };
    repo.upsert_synthetic_check(&check_updated)
        .await
        .expect("update synthetic check");

    assert_eq!(
        repo.list_synthetic_checks()
            .await
            .expect("list synthetic checks"),
        vec![check_updated]
    );

    assert!(matches!(
        repo.insert_synthetic_result("chk-http", true, Some(-1.0), "neg", 300)
            .await,
        Err(PgTelemetryOpsError::InvalidInput {
            field: "latency_ms",
            ..
        })
    ));

    let ok_res = repo
        .insert_synthetic_result("chk-http", true, Some(14.2), "200 ok", 300)
        .await
        .expect("insert ok synthetic result");
    let timeout_res = repo
        .insert_synthetic_result("chk-http", false, None, "timeout", 330)
        .await
        .expect("insert timeout synthetic result");
    assert_eq!(ok_res.latency_ms, Some(14.2));
    assert_eq!(timeout_res.latency_ms, None);
    assert!(timeout_res.id > ok_res.id);
}

async fn verify_audit_chain(repo: &PgTelemetryOpsRepo) {
    let genesis = "0".repeat(64);
    let h1 = "a".repeat(64);
    let h2 = "b".repeat(64);
    let bad_upper = "A".repeat(64);

    assert!(matches!(
        repo.append_audit_chain(
            "admin@example.com",
            "update",
            "node-01",
            "ok",
            "",
            100,
            &genesis,
            &bad_upper,
        )
        .await,
        Err(PgTelemetryOpsError::InvalidInput {
            field: "entry_hash",
            ..
        })
    ));

    let e1 = repo
        .append_audit_chain(
            "admin@example.com",
            "service.create",
            "svc-grafana",
            "allowed",
            "initial entry",
            100,
            &genesis,
            &h1,
        )
        .await
        .expect("append genesis entry");
    let e2 = repo
        .append_audit_chain(
            "admin@example.com",
            "power.wake",
            "node-offline",
            "dispatched",
            "",
            120,
            &h1,
            &h2,
        )
        .await
        .expect("append chained entry");

    assert_eq!(
        repo.list_audit_chain(1).await.expect("latest audit entry"),
        vec![e2.clone()]
    );
    assert_eq!(
        repo.list_audit_chain(10).await.expect("all audit entries"),
        vec![e2, e1]
    );
}

async fn verify_ops(repo: &PgTelemetryOpsRepo) {
    let service = PgServiceCatalogRow {
        service_id: "svc-grafana".to_owned(),
        name: "Grafana".to_owned(),
        category: "monitoring".to_owned(),
        asset_id: Some("node-01".to_owned()),
        group_name: "core".to_owned(),
        endpoint_url: "https://grafana.example.com".to_owned(),
        port: Some(3000),
        health_path: "/api/health".to_owned(),
        health_status: "unknown".to_owned(),
        last_checked_unix: None,
        tags: vec!["metrics".to_owned()],
        created_unix: 100,
        updated_unix: 100,
    };
    repo.upsert_service(&service).await.expect("insert service");

    let updated_service = PgServiceCatalogRow {
        health_status: "healthy".to_owned(),
        last_checked_unix: Some(250),
        tags: vec!["metrics".to_owned(), "dashboards".to_owned()],
        created_unix: 999,
        updated_unix: 250,
        ..service
    };
    repo.upsert_service(&updated_service)
        .await
        .expect("update service");

    let services = repo.list_services().await.expect("list services");
    assert_eq!(services.len(), 1);
    assert_eq!(services[0].created_unix, 100);
    assert_eq!(services[0].updated_unix, 250);
    assert_eq!(services[0].health_status, "healthy");
    assert_eq!(
        services[0].tags,
        vec!["metrics".to_owned(), "dashboards".to_owned()]
    );

    let plan = PgUpdatePlanRow {
        plan_id: "plan-01".to_owned(),
        name: "Monthly patch".to_owned(),
        strategy: "canary".to_owned(),
        batch_size: 1,
        failure_threshold: 1,
        status: "running".to_owned(),
        halt_reason: String::new(),
        scopes: vec!["os_packages".to_owned(), "containers".to_owned()],
        dry_run: false,
        created_by: "admin@example.com".to_owned(),
        created_unix: 150,
        updated_unix: 160,
        completed_unix: None,
    };
    repo.upsert_update_plan(&plan)
        .await
        .expect("upsert update plan");
    let (plan_status, plan_scopes): (String, Json<Vec<String>>) =
        sqlx::query_as("SELECT status, scopes FROM update_plans WHERE plan_id = $1")
            .bind("plan-01")
            .fetch_one(repo.pool().as_postgres().expect("postgres pool"))
            .await
            .expect("read update plan");
    assert_eq!(plan_status, "running");
    assert_eq!(plan_scopes.0, plan.scopes);

    let power = PgPowerRequestRow {
        request_id: "pwr-01".to_owned(),
        asset_id: "node-offline".to_owned(),
        action: "wake".to_owned(),
        status: "dispatched".to_owned(),
        actor_id: "admin@example.com".to_owned(),
        reason: "scheduled startup".to_owned(),
        mac_address: Some("02:00:00:00:00:01".to_owned()),
        created_unix: 170,
        updated_unix: 170,
    };
    repo.insert_power_request(&power)
        .await
        .expect("insert power request");
    let stored_power = sqlx::query_as::<Postgres, PgPowerRequestRow>(
        "SELECT request_id, asset_id, action, status, actor_id, reason, mac_address, \
                created_unix, updated_unix \
         FROM power_requests WHERE request_id = $1",
    )
    .bind("pwr-01")
    .fetch_one(repo.pool().as_postgres().expect("postgres pool"))
    .await
    .expect("read power request");
    assert_eq!(stored_power, power);

    let setting = PgRuntimeSettingRow {
        setting_key: "metrics.retention_days".to_owned(),
        value_type: "integer".to_owned(),
        value_json: json!(30),
        source: "ui".to_owned(),
        updated_by: "admin@example.com".to_owned(),
        updated_unix: 180,
    };
    repo.upsert_runtime_setting(&setting)
        .await
        .expect("upsert runtime setting");
    let updated_setting = PgRuntimeSettingRow {
        value_json: json!(90),
        updated_unix: 190,
        ..setting
    };
    repo.upsert_runtime_setting(&updated_setting)
        .await
        .expect("update runtime setting");
    assert_eq!(
        repo.list_runtime_settings()
            .await
            .expect("list runtime settings"),
        vec![updated_setting]
    );
}

async fn verify_db_check_constraints(pool: &sqlx::PgPool) {
    let nan_res = sqlx::query::<Postgres>(
        "INSERT INTO metric_points (asset_id, metric, value, recorded_unix) \
         VALUES ('node-01', 'cpu_pct', 'NaN'::double precision, 1)",
    )
    .execute(pool)
    .await;
    assert!(nan_res.is_err(), "Postgres must reject NaN metric values");

    let bad_hash_res = sqlx::query::<Postgres>(
        "INSERT INTO audit_chain \
             (actor, action, target, outcome, detail, created_unix, prev_hash, entry_hash) \
         VALUES ('a', 'b', 'c', 'd', '', 1, 'short', 'also-short')",
    )
    .execute(pool)
    .await;
    assert!(bad_hash_res.is_err(), "Postgres must reject non-hex hashes");
}
