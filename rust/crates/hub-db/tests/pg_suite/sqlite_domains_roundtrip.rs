//! SQLite integration tests for groups, alerting, automation, schedules,
//! webhooks, jobs, and cross-table v2 snapshot portability.

use serde_json::json;

use labtether_hub_db::pg_alerting::{
    PgAlertRuleRow, PgAlertSilenceRow, PgAlertingRepo, PgIncidentRow,
};
use labtether_hub_db::pg_automation::{
    PgAutomationRepo, PgJobRow, PgSavedActionRow, PgScheduleRow, PgWebhookDeliveryRow, PgWebhookRow,
};
use labtether_hub_db::pg_automation_runs::PgActionLastRun;
use labtether_hub_db::pg_groups::{
    PgAssetGroupRow, PgFailoverPolicyRow, PgGroupEdit, PgGroupsRepo, PgMaintenanceWindowRow,
    PgSavedTargets, PgTopologyEdgeRow,
};
use labtether_hub_db::pg_record_edits::PgWebhookEdit;
use labtether_hub_db::{DbPool, HubStore, SqliteStore, StoredAsset};

async fn seed_asset(store: &SqliteStore, id: &str, name: &str, now: i64) {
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

#[tokio::test]
async fn sqlite_groups_alerting_and_automation_round_trip() {
    let store = SqliteStore::in_memory().await.expect("sqlite in-memory");
    let pool: DbPool = store.pool().clone().into();
    let now = 1_770_100_000;
    seed_asset(&store, "node-01", "nas01", now).await;
    seed_asset(&store, "node-02", "nas02", now).await;

    // 1. Groups, maintenance, failover, topology
    let groups = PgGroupsRepo::new(pool.clone());
    groups
        .upsert_group(PgAssetGroupRow {
            id: "grp-01".to_owned(),
            name: "Storage".to_owned(),
            description: "NAS boxes".to_owned(),
            profile: json!({"tier": "core"}),
            created_unix: now,
            updated_unix: now,
        })
        .await
        .expect("upsert group");
    groups
        .add_member("grp-01", "node-01")
        .await
        .expect("add member");
    groups
        .insert_maintenance_window(PgMaintenanceWindowRow {
            id: "mw-01".to_owned(),
            group_id: "grp-01".to_owned(),
            reason: "Patching".to_owned(),
            starts_unix: now,
            ends_unix: now + 3600,
            suppress_alerts: true,
            block_power_actions: true,
            block_updates: Some(false),
            created_by: "admin".to_owned(),
            cancelled: false,
        })
        .await
        .expect("insert mw");
    groups
        .upsert_failover_policy(PgFailoverPolicyRow {
            id: "fp-01".to_owned(),
            group_id: "grp-01".to_owned(),
            primary_asset_id: "node-01".to_owned(),
            standby_asset_ids: vec!["node-02".to_owned()],
            health_quorum: 1,
            auto_failover: true,
        })
        .await
        .expect("upsert failover");
    let old_edge = PgTopologyEdgeRow {
        source_asset_id: "node-01".to_owned(),
        target_asset_id: "node-02".to_owned(),
        relation: "replicates_to".to_owned(),
        latency_ms: Some(1.5),
        updated_unix: now,
    };
    let new_edge = PgTopologyEdgeRow {
        relation: "depends_on".to_owned(),
        latency_ms: Some(2.25),
        updated_unix: now + 10,
        ..old_edge.clone()
    };
    groups
        .upsert_topology_edge(old_edge.clone())
        .await
        .expect("upsert edge");
    groups
        .replace_topology_edge(&old_edge, &new_edge)
        .await
        .expect("replace edge");

    // 2. Alerting rules, silences, incidents, notes
    let alerting = PgAlertingRepo::new(pool.clone());
    alerting
        .upsert_rule(&PgAlertRuleRow {
            id: "rule-01".to_owned(),
            name: "High CPU".to_owned(),
            metric: "cpu_pct".to_owned(),
            comparator: "gt".to_owned(),
            threshold: 90.0,
            for_secs: 60,
            severity: "warning".to_owned(),
            scope_asset_id: Some("node-01".to_owned()),
            enabled: true,
            created_unix: now,
            updated_unix: now,
        })
        .await
        .expect("upsert rule");
    alerting
        .insert_silence(&PgAlertSilenceRow {
            id: "sil-01".to_owned(),
            rule_id: Some("rule-01".to_owned()),
            asset_id: Some("node-01".to_owned()),
            reason: "Testing".to_owned(),
            starts_unix: now - 60,
            ends_unix: now + 600,
            created_by: "admin".to_owned(),
            cancelled: false,
        })
        .await
        .expect("insert silence");
    assert_eq!(
        alerting.list_active_silences(now).await.expect("sil").len(),
        1
    );
    alerting
        .open_incident(&PgIncidentRow {
            id: "inc-01".to_owned(),
            rule_id: "rule-01".to_owned(),
            asset_id: "node-01".to_owned(),
            severity: "warning".to_owned(),
            state: "open".to_owned(),
            title: "High CPU".to_owned(),
            summary: "CPU high".to_owned(),
            opened_unix: now,
            acknowledged_unix: None,
            resolved_unix: None,
            silenced: false,
        })
        .await
        .expect("open incident");
    alerting
        .acknowledge_incident("inc-01", now + 10)
        .await
        .expect("ack incident");
    alerting
        .add_incident_note("inc-01", "admin", "Checking load", now + 15)
        .await
        .expect("add note");
    assert_eq!(
        alerting
            .list_incident_notes("inc-01")
            .await
            .expect("notes")
            .len(),
        1
    );

    // 3. Automation: saved actions, schedules, webhooks, deliveries, jobs
    let auto = PgAutomationRepo::new(pool.clone());
    auto.upsert_saved_action(&PgSavedActionRow {
        id: "act-01".to_owned(),
        name: "Health Check".to_owned(),
        description: "Check uptime".to_owned(),
        steps: json!([{"kind": "shell", "command": "uptime"}]),
        created_by: "admin".to_owned(),
        created_unix: now,
        updated_unix: now,
    })
    .await
    .expect("upsert action");
    assert!(
        auto.set_action_last_run(&PgActionLastRun {
            id: "act-01".to_owned(),
            last_run_unix: now + 5,
            last_run_status: "succeeded".to_owned(),
            last_run_error: None,
        })
        .await
        .expect("set last run")
    );
    auto.upsert_schedule(&PgScheduleRow {
        id: "sch-01".to_owned(),
        name: "Hourly".to_owned(),
        spec_kind: "cron".to_owned(),
        spec_value: "0 * * * *".to_owned(),
        action_id: Some("act-01".to_owned()),
        command: String::new(),
        targets: vec!["grp-01".to_owned()],
        group_id: Some("grp-01".to_owned()),
        enabled: true,
        created_by: "admin".to_owned(),
        owner_user_id: None,
        created_by_key_id: None,
        created_unix: now,
        updated_unix: now,
        last_run_unix: None,
        next_run_unix: Some(now - 10),
        last_run_status: "never".to_owned(),
        last_error: String::new(),
        last_run_job_id: None,
    })
    .await
    .expect("upsert schedule");
    assert_eq!(auto.list_due_schedules(now).await.expect("due").len(), 1);
    assert!(
        auto.advance_schedule_next_run("sch-01", now + 3600, now)
            .await
            .expect("advance schedule")
    );

    auto.upsert_webhook(&PgWebhookRow {
        id: "wh-01".to_owned(),
        name: "Ops Hook".to_owned(),
        url: "https://hooks.example.com/v1".to_owned(),
        secret_ciphertext: "enc-v1:opaque".to_owned(),
        events: vec!["alert.opened".to_owned()],
        allow_private: false,
        enabled: true,
        max_attempts: 3,
        created_by: "admin".to_owned(),
        owner_user_id: None,
        created_by_key_id: None,
        created_unix: now,
        updated_unix: now,
        last_triggered_unix: None,
    })
    .await
    .expect("upsert webhook");
    assert!(
        auto.edit_webhook(&PgWebhookEdit {
            id: "wh-01",
            name: "Ops Hook v2",
            url: "https://hooks.example.com/v2",
            events: &["alert.opened".to_owned(), "alert.closed".to_owned()],
            secret_ciphertext: None,
            now_unix: now + 20,
        })
        .await
        .expect("edit webhook")
    );
    auto.record_webhook_delivery(&PgWebhookDeliveryRow {
        id: "whd-01".to_owned(),
        webhook_id: "wh-01".to_owned(),
        event_type: "alert.opened".to_owned(),
        payload: json!({"asset_id": "node-01"}),
        signature: "sha256=abc".to_owned(),
        status: "pending".to_owned(),
        attempt_count: 1,
        max_attempts: 3,
        http_status: None,
        last_error: String::new(),
        next_attempt_unix: now,
        created_unix: now,
        updated_unix: now,
        delivered_unix: None,
    })
    .await
    .expect("record delivery");
    assert_eq!(
        auto.list_pending_webhook_deliveries(now, 10)
            .await
            .expect("pending deliveries")
            .len(),
        1
    );
    auto.enqueue_job(&PgJobRow {
        id: "job-01".to_owned(),
        kind: "run_action".to_owned(),
        priority: 10,
        status: "queued".to_owned(),
        payload: json!({"action_id": "act-01"}),
        attempts: 0,
        max_attempts: 3,
        last_error: String::new(),
        available_unix: now - 5,
        locked_unix: None,
        lock_token: None,
        completed_unix: None,
        cancelled_unix: None,
        created_unix: now,
        updated_unix: now,
    })
    .await
    .expect("enqueue job");
    let claimed = auto
        .claim_next_job(now, "lease-01")
        .await
        .expect("claim job")
        .expect("job claimed");
    assert_eq!(claimed.id, "job-01");
    assert_eq!(claimed.attempts, 1);

    // Atomic group edit touching schedules and saved_actions
    groups
        .edit_group(&PgGroupEdit {
            group: PgAssetGroupRow {
                id: "grp-01".to_owned(),
                name: "Core Storage".to_owned(),
                description: "Renamed".to_owned(),
                profile: json!({"tier": "primary"}),
                created_unix: now,
                updated_unix: now + 50,
            },
            members: Some(vec!["node-01".to_owned(), "node-02".to_owned()]),
            targets: PgSavedTargets {
                schedule_targets: vec![("sch-01".to_owned(), json!(["grp-01"]))],
                action_steps: vec![(
                    "act-01".to_owned(),
                    json!([{"kind": "shell", "command": "uptime -p"}]),
                )],
                plan_targets: vec![],
            },
        })
        .await
        .expect("atomic edit group");

    let snap = store.export_snapshot().await.expect("export snapshot");
    let target = SqliteStore::in_memory().await.expect("target sqlite");
    target
        .restore_snapshot(snap)
        .await
        .expect("restore snapshot");

    let t_pool: DbPool = target.pool().clone().into();
    assert_eq!(
        PgGroupsRepo::new(t_pool.clone())
            .list_groups()
            .await
            .expect("t groups")[0]
            .name,
        "Core Storage"
    );
    assert_eq!(
        PgAlertingRepo::new(t_pool.clone())
            .list_incident_notes("inc-01")
            .await
            .expect("t notes")
            .len(),
        1
    );
    assert_eq!(
        PgAutomationRepo::new(t_pool)
            .list_webhooks()
            .await
            .expect("t webhooks")[0]
            .name,
        "Ops Hook v2"
    );
}
