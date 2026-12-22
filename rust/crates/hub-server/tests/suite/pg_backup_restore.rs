//! Live PostgreSQL 19 test verifying full backup -> wipe -> restore -> Hub restart,
//! plus format version 1 backwards-compatible restore and sub-router PG persistence/hydration.

use std::sync::Arc;

use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_db::{
    ALL_BACKUP_TABLES, HubSnapshot, HubStore, PostgresStore, SNAPSHOT_FORMAT_VERSION,
    SNAPSHOT_FORMAT_VERSION_V1, StoredAlert, StoredAsset, unix_now,
};
use labtether_hub_server::{PgHubRepos, TestHub};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Postgres};

const API_TOKEN: &str = "api-token-pg19-backup";
const AGENT_TOKEN: &str = "agent-token-pg19-backup";

async fn req_json(method: Method, url: &str, body: Option<Value>) -> (StatusCode, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut builder = Request::builder()
        .method(method)
        .uri(url)
        .header(AUTHORIZATION, format!("Bearer {API_TOKEN}"));
    let bytes = if let Some(val) = body {
        builder = builder.header(CONTENT_TYPE, "application/json");
        Bytes::from(serde_json::to_vec(&val).expect("encode json"))
    } else {
        Bytes::new()
    };
    let req = builder.body(Full::new(bytes)).expect("build request");
    let resp = client.request(req).await.expect("send request");
    let status = resp.status();
    let raw = resp
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes();
    let parsed = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&raw).expect("decode json")
    };
    (status, parsed)
}

/// Risk: Hub backup/restore dropping non-asset tables (users, API keys, secrets, groups, alert
/// rules, schedules, webhooks, audit events) or failing to re-hydrate sub-routers on restart
/// causes catastrophic data loss during PostgreSQL 19 disaster recovery.
#[tokio::test]
async fn postgres_all_table_backup_wipe_restore_survives_hub_restart() {
    let Some(db) = TestPgDb::from_env("pg19_backup")
        .await
        .expect("create isolated test db")
    else {
        eprintln!("skipping pg_backup_restore: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let now = unix_now();
    let pg = Arc::new(db.store().clone());
    let hub = TestHub::start_with_postgres(Arc::clone(&pg), API_TOKEN, AGENT_TOKEN).await;
    let base = hub.base_url();

    // Seed assets + alerts directly and via HTTP routes across all sub-routers.
    pg.upsert_asset(StoredAsset {
        asset_id: "node-nas01".to_owned(),
        name: "nas01".to_owned(),
        status: "degraded".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        last_seen_unix: now,
        ..StoredAsset::default()
    })
    .await
    .expect("seed asset");
    pg.upsert_alert(StoredAlert {
        asset_id: "node-nas01".to_owned(),
        asset_name: "nas01".to_owned(),
        summary: "nas01 disk pool degraded".to_owned(),
        active: true,
        acknowledged: false,
        updated_unix: now,
        ..StoredAlert::default()
    })
    .await
    .expect("seed alert");
    let _ = pg.acknowledge_alert("node-nas01").await.expect("ack alert");

    // Seed BYTEA encrypted secret to prove binary round-trip via jsonb_populate_recordset.
    let repos = PgHubRepos::from_store(&pg);
    let cipher_bytes = vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01, 0xFF];
    repos
        .secrets
        .upsert_secret("hub", "master-backup-test", 1, &cipher_bytes, now)
        .await
        .expect("seed secret");

    // Persist through live HTTP API handlers into PostgreSQL.
    let (st, _) = req_json(
        Method::POST,
        &format!("{base}/api/v2/users"),
        Some(json!({ "username": "alice", "role": "operator", "password": "correct horse 42" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = req_json(
        Method::POST,
        &format!("{base}/api/v2/api-keys"),
        Some(json!({ "name": "ci-key", "role": "operator", "scopes": ["assets:read"] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = req_json(
        Method::POST,
        &format!("{base}/api/v2/alerts/rules"),
        Some(json!({
            "name": "High CPU",
            "metric": "cpu_percent",
            "comparator": "gt",
            "threshold": 90.0,
            "severity": "critical"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = req_json(
        Method::POST,
        &format!("{base}/api/v2/groups"),
        Some(json!({ "name": "Storage", "asset_ids": ["node-nas01"] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = req_json(
        Method::POST,
        &format!("{base}/api/v2/schedules"),
        Some(json!({
            "name": "Nightly df",
            "cron_expr": "0 3 * * *",
            "command": "df -h",
            "targets": ["node-nas01"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = req_json(
        Method::POST,
        &format!("{base}/api/v2/webhooks"),
        Some(json!({
            "name": "Ops Hook",
            "url": "https://hooks.example.com/ops",
            "events": ["alert.opened"],
            "secret": "whsec-demo-value"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Export full format v2 snapshot covering all tables.
    let snapshot = pg.export_snapshot().await.expect("export full snapshot");
    assert_eq!(snapshot.format_version, SNAPSHOT_FORMAT_VERSION);
    assert_eq!(snapshot.tables.len(), ALL_BACKUP_TABLES.len());
    let raw_bytes = snapshot.to_json_vec().expect("serialize v2 snapshot");

    // Stop Hub and wipe ALL tables.
    drop(hub);
    for table in ALL_BACKUP_TABLES.iter().rev() {
        let sql = format!("DELETE FROM {table}");
        sqlx::query::<Postgres>(AssertSqlSafe(sql))
            .execute(pg.pool())
            .await
            .expect("wipe table");
    }
    assert!(pg.list_assets().await.unwrap().is_empty());
    assert!(repos.auth.list_users().await.unwrap().is_empty());
    assert!(repos.groups.list_groups().await.unwrap().is_empty());

    // Restore v2 snapshot and reconnect as a fresh Hub process.
    let decoded = HubSnapshot::from_json_slice(&raw_bytes).expect("decode v2 snapshot");
    pg.restore_snapshot(decoded)
        .await
        .expect("restore full snapshot");

    drop(repos);
    drop(pg);

    let restarted_pg = Arc::new(
        PostgresStore::connect_and_migrate(db.database_url())
            .await
            .expect("reconnect after restore"),
    );
    let restarted_repos = PgHubRepos::from_store(&restarted_pg);
    let restored_secret = restarted_repos
        .secrets
        .get_secret("hub", "master-backup-test")
        .await
        .expect("get restored secret")
        .expect("secret row restored");
    assert_eq!(restored_secret.ciphertext, cipher_bytes);

    let restarted_hub =
        TestHub::start_with_postgres(Arc::clone(&restarted_pg), API_TOKEN, AGENT_TOKEN).await;
    let rbase = restarted_hub.base_url();

    // Verify every domain re-hydrated cleanly through the live Hub HTTP API!
    let (st, users) = req_json(Method::GET, &format!("{rbase}/api/v2/users"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        users
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["username"] == "alice")
    );

    let (st, keys) = req_json(Method::GET, &format!("{rbase}/api/v2/api-keys"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        keys.as_array()
            .unwrap()
            .iter()
            .any(|k| k["name"] == "ci-key")
    );

    let (st, rules) = req_json(Method::GET, &format!("{rbase}/api/v2/alerts/rules"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        rules
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "High CPU")
    );

    let (st, groups) = req_json(Method::GET, &format!("{rbase}/api/v2/groups"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        groups
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["name"] == "Storage")
    );

    let (st, schedules) = req_json(Method::GET, &format!("{rbase}/api/v2/schedules"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        schedules
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "Nightly df")
    );

    let (st, webhooks) = req_json(Method::GET, &format!("{rbase}/api/v2/webhooks"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        webhooks
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["name"] == "Ops Hook")
    );

    let (st, audit) = req_json(Method::GET, &format!("{rbase}/api/v2/audit"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!audit.as_array().unwrap().is_empty());

    // Confirm BIGSERIAL sequence realigned cleanly by appending a new audit chain row.
    restarted_repos
        .persist_audit_entry(
            "alice",
            "backup.verified",
            "pg19",
            "allowed",
            "ok",
            now + 60,
        )
        .await
        .expect("append audit entry after sequence reset");

    // Verify backwards-compatible format v1 snapshot restore still works on PostgreSQL 19.
    let v1_json = serde_json::to_vec(&json!({
        "format_version": SNAPSHOT_FORMAT_VERSION_V1,
        "exported_unix": now,
        "assets": [{
            "asset_id": "node-v1",
            "name": "legacy01",
            "status": "online",
            "platform": "linux",
            "capabilities": [],
            "last_seen_unix": now
        }],
        "alerts": []
    }))
    .expect("encode v1 json");
    let v1_snap = HubSnapshot::from_json_slice(&v1_json).expect("parse v1 snapshot");
    restarted_pg
        .restore_snapshot(v1_snap)
        .await
        .expect("restore v1 snapshot");
    let restored_assets = restarted_pg.list_assets().await.expect("list assets");
    assert_eq!(restored_assets.len(), 1);
    assert_eq!(restored_assets[0].asset_id, "node-v1");

    drop(restarted_hub);
    restarted_pg.pool().close().await;
    db.cleanup().await;
}
