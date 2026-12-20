//! Live PostgreSQL restart-persistence test across all six domain repositories and `TestHub`.

use std::sync::Arc;

use labtether_client_core::HubClient;
use labtether_hub_core::telemetry::GENESIS_PREV_HASH;
use labtether_hub_db::pg_alerting::{PgAlertRuleRow, PgIncidentRow};
use labtether_hub_db::pg_auth::PgUserRow;
use labtether_hub_db::pg_automation::{PgSavedActionRow, PgWebhookRow};
use labtether_hub_db::pg_groups::{PgAssetGroupRow, PgTopologyEdgeRow};
use labtether_hub_db::pg_telemetry_ops::{PgRuntimeSettingRow, PgServiceCatalogRow};
use labtether_hub_db::{HubStore, PostgresStore, StoredAsset, unix_now};
use labtether_hub_server::TestHub;
use labtether_hub_server::pg_backing::{PgDomainSummary, PgHubRepos};
use labtether_protocol::HeartbeatData;
use serde_json::json;
use sqlx::{PgPool, Postgres};

const API_TOKEN: &str = "api-token-pg-restart";
const AGENT_TOKEN: &str = "agent-token-pg-restart";

/// Risk: dropping and reconnecting the Hub against PostgreSQL 18 could lose persisted domain
/// rows, break hash-chained audit verification, or stop serving heartbeat-registered nodes.
#[tokio::test]
async fn postgres_domain_state_and_nodes_survive_hub_restart() {
    let database_url = std::env::var("LABTETHER_TEST_DATABASE_URL")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let Some(database_url) = database_url else {
        eprintln!("skipping pg_restart_persistence: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let now = unix_now();
    let expected_secret = b"enc-v1-ciphertext-bytes";

    // Phase 1: migrate, ingest a real heartbeat through TestHub, seed all six repos, then stop.
    let store = PostgresStore::connect_and_migrate(&database_url)
        .await
        .expect("connect and migrate initial store");
    truncate_all(store.pool()).await;

    let hub = TestHub::start_with_store(Arc::new(store.clone()), API_TOKEN, AGENT_TOKEN).await;
    let client =
        HubClient::new(&hub.base_url(), Some(API_TOKEN.to_owned())).expect("build hub client");
    let heartbeat = HeartbeatData {
        asset_id: "Lab-Node-01".to_owned(),
        r#type: "server".to_owned(),
        name: "nas01".to_owned(),
        source: "agent".to_owned(),
        status: "online".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        ..HeartbeatData::default()
    };
    let ack = client
        .post_heartbeat(AGENT_TOKEN, &heartbeat)
        .await
        .expect("post heartbeat");
    assert!(ack.accepted);
    assert_eq!(ack.asset_id, "lab-node-01");

    store
        .upsert_asset(StoredAsset {
            asset_id: "pve-01".to_owned(),
            name: "pve01".to_owned(),
            status: "online".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["docker".to_owned()],
            last_seen_unix: now,
        })
        .await
        .expect("upsert secondary asset");

    let repos = PgHubRepos::from_store(&store);
    let (entry1, entry2) = seed_all_repos(&repos, now, expected_secret).await;
    assert_eq!(entry1.prev_hash, GENESIS_PREV_HASH);
    assert_eq!(entry2.prev_hash, entry1.entry_hash);

    drop(client);
    drop(hub);
    drop(repos);
    drop(store);

    // Phase 2: reconnect from scratch as a fresh Hub process and verify all persisted state.
    let restarted_store = PostgresStore::connect_and_migrate(&database_url)
        .await
        .expect("connect and migrate restarted store");
    let restarted_repos = PgHubRepos::from_store(&restarted_store);

    let summary = restarted_repos
        .load_domain_summary()
        .await
        .expect("load domain summary after restart");
    assert_eq!(
        summary,
        PgDomainSummary {
            users: 1,
            groups: 1,
            topology_edges: 1,
            alert_rules: 1,
            open_incidents: 1,
            saved_actions: 1,
            webhooks: 1,
            services: 1,
            runtime_settings: 1,
        }
    );

    let secret = restarted_repos
        .secrets
        .get_secret("hub", "webhook-key")
        .await
        .expect("read secret after restart")
        .expect("secret row persisted");
    assert_eq!(secret.ciphertext.as_slice(), expected_secret);

    assert!(
        restarted_repos
            .verify_persisted_audit_chain(50)
            .await
            .expect("verify persisted audit chain"),
        "persisted audit chain must remain valid across restart"
    );
    let audit_rows = restarted_repos
        .telemetry_ops
        .list_audit_chain(10)
        .await
        .expect("list persisted audit rows");
    assert_eq!(audit_rows, vec![entry2, entry1.clone()]);

    let restarted_hub =
        TestHub::start_with_store(Arc::new(restarted_store.clone()), API_TOKEN, AGENT_TOKEN).await;
    let restarted_client = HubClient::new(&restarted_hub.base_url(), Some(API_TOKEN.to_owned()))
        .expect("build restarted hub client");
    let nodes = restarted_client
        .list_nodes()
        .await
        .expect("list nodes after restart");
    assert_eq!(nodes.len(), 2);
    let primary = nodes
        .iter()
        .find(|node| node.asset_id == "lab-node-01")
        .expect("heartbeat node persisted after restart");
    assert_eq!(primary.name, "nas01");
    assert_eq!(primary.status, "online");
    assert_eq!(primary.capabilities, vec!["terminal", "files"]);
    assert!(nodes.iter().any(|node| node.asset_id == "pve-01"));

    // Confirm audit tampering is caught before cleaning up.
    sqlx::query::<Postgres>("UPDATE audit_chain SET detail = 'tampered' WHERE seq = $1")
        .bind(entry1.seq)
        .execute(restarted_store.pool())
        .await
        .expect("tamper audit row");
    assert!(
        !restarted_repos
            .verify_persisted_audit_chain(50)
            .await
            .expect("verify tampered audit chain"),
        "tampered audit chain must fail verification"
    );

    drop(restarted_client);
    drop(restarted_hub);
    truncate_all(restarted_store.pool()).await;
}

async fn seed_all_repos(
    repos: &PgHubRepos,
    now: i64,
    secret_ciphertext: &[u8],
) -> (
    labtether_hub_db::pg_telemetry_ops::PgAuditChainRow,
    labtether_hub_db::pg_telemetry_ops::PgAuditChainRow,
) {
    repos
        .auth
        .insert_user(&PgUserRow {
            id: "usr-ops-01".to_owned(),
            username: "ops01".to_owned(),
            display_name: "Operations".to_owned(),
            role: "operator".to_owned(),
            password_hash: "argon2id-test-placeholder".to_owned(), // gitleaks:allow
            disabled: false,
            created_unix: now,
            updated_unix: now,
        })
        .await
        .expect("insert user");

    repos
        .secrets
        .upsert_secret("hub", "webhook-key", 1, secret_ciphertext, now)
        .await
        .expect("upsert secret");

    repos
        .groups
        .upsert_group(PgAssetGroupRow {
            id: "grp-core".to_owned(),
            name: "core-storage".to_owned(),
            description: "Core storage nodes".to_owned(),
            profile: json!({ "tier": "storage" }),
            created_unix: now,
            updated_unix: now,
        })
        .await
        .expect("upsert group");
    repos
        .groups
        .add_member("grp-core", "lab-node-01")
        .await
        .expect("add group member");
    repos
        .groups
        .upsert_topology_edge(PgTopologyEdgeRow {
            source_asset_id: "lab-node-01".to_owned(),
            target_asset_id: "pve-01".to_owned(),
            relation: "hosted_on".to_owned(),
            latency_ms: Some(0.8),
            updated_unix: now,
        })
        .await
        .expect("upsert topology edge");

    repos
        .alerting
        .upsert_rule(&PgAlertRuleRow {
            id: "rule-cpu-high".to_owned(),
            name: "High CPU".to_owned(),
            metric: "cpu_pct".to_owned(),
            comparator: "gt".to_owned(),
            threshold: 90.0,
            for_secs: 120,
            severity: "warning".to_owned(),
            scope_asset_id: Some("lab-node-01".to_owned()),
            enabled: true,
            created_unix: now,
            updated_unix: now,
        })
        .await
        .expect("upsert alert rule");
    repos
        .alerting
        .open_incident(&PgIncidentRow {
            id: "inc-01".to_owned(),
            rule_id: "rule-cpu-high".to_owned(),
            asset_id: "lab-node-01".to_owned(),
            severity: "warning".to_owned(),
            state: "open".to_owned(),
            title: "CPU above 90%".to_owned(),
            summary: "nas01 sustained 94% CPU".to_owned(),
            opened_unix: now,
            acknowledged_unix: None,
            resolved_unix: None,
            silenced: false,
        })
        .await
        .expect("open incident");

    repos
        .automation
        .upsert_saved_action(&PgSavedActionRow {
            id: "act-df".to_owned(),
            name: "Check disk usage".to_owned(),
            description: "Reports filesystem usage".to_owned(),
            steps: json!([{ "command": "df -h" }]),
            created_by: "usr-ops-01".to_owned(),
            created_unix: now,
            updated_unix: now,
        })
        .await
        .expect("upsert saved action");
    repos
        .automation
        .upsert_webhook(&PgWebhookRow {
            id: "wh-alerts".to_owned(),
            name: "Alerts hook".to_owned(),
            url: "https://hooks.example.com/alerts".to_owned(),
            secret_ciphertext: "enc-v1:webhook-secret".to_owned(),
            events: vec!["incident.opened".to_owned()],
            allow_private: false,
            enabled: true,
            max_attempts: 5,
            created_by: "usr-ops-01".to_owned(),
            created_unix: now,
            updated_unix: now,
            last_triggered_unix: None,
        })
        .await
        .expect("upsert webhook");

    repos
        .telemetry_ops
        .upsert_service(&PgServiceCatalogRow {
            service_id: "svc-metrics".to_owned(),
            name: "Metrics".to_owned(),
            category: "monitoring".to_owned(),
            asset_id: Some("lab-node-01".to_owned()),
            group_name: "core-storage".to_owned(),
            endpoint_url: "https://metrics.example.com".to_owned(),
            port: Some(3000),
            health_path: "/healthz".to_owned(),
            health_status: "healthy".to_owned(),
            last_checked_unix: Some(now),
            tags: vec!["metrics".to_owned()],
            created_unix: now,
            updated_unix: now,
        })
        .await
        .expect("upsert service");
    repos
        .telemetry_ops
        .upsert_runtime_setting(&PgRuntimeSettingRow {
            setting_key: "metrics.retention_days".to_owned(),
            value_type: "integer".to_owned(),
            value_json: json!(30),
            source: "ui".to_owned(),
            updated_by: "usr-ops-01".to_owned(),
            updated_unix: now,
        })
        .await
        .expect("upsert runtime setting");

    let entry1 = repos
        .persist_audit_entry(
            "ops01",
            "service.create",
            "svc-metrics",
            "allowed",
            "added metrics service",
            now,
        )
        .await
        .expect("persist first audit entry");
    let entry2 = repos
        .persist_audit_entry(
            "ops01",
            "webhook.create",
            "wh-alerts",
            "allowed",
            "added alerts webhook",
            now + 5,
        )
        .await
        .expect("persist second audit entry");

    (entry1, entry2)
}

async fn truncate_all(pool: &PgPool) {
    sqlx::query::<Postgres>(
        "TRUNCATE TABLE \
             audit_chain, synthetic_results, synthetic_checks, log_entries, metric_points, \
             runtime_settings, power_requests, update_targets, update_plans, service_catalog, \
             job_queue, webhook_deliveries, webhooks, schedules, saved_actions, \
             incident_notes, incidents, alert_silences, alert_rules, \
             topology_edges, failover_policies, maintenance_windows, asset_group_members, \
             asset_groups, agent_certificates, enrollment_tokens, encrypted_secrets, \
             api_keys, sessions, users, audit_events, alert_incidents, assets \
         RESTART IDENTITY CASCADE",
    )
    .execute(pool)
    .await
    .expect("truncate all hub tables");
}
