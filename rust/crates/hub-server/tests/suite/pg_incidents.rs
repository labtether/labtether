//! Incidents on PostgreSQL, over a restart and a restored backup.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;
use serde_json::json;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const INCIDENTS: &str = "/api/v2/incidents";

async fn start(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url()).await;
    TestHub::start_with_postgres(Arc::new(pg.expect("connect")), HUB_TOKEN, "shared").await
}

/// Risk: notes and the review of an incident are gone after a restart, or are missing from a
/// backup.
#[tokio::test]
async fn an_incident_survives_a_restart_and_a_restored_backup() {
    let db = TestPgDb::from_env("pg19_incidents").await.expect("test db");
    let Some(db) = db else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let hub = start(&db).await;
    let beat = json!({"asset_id": "nas01", "type": "host", "name": "nas01", "source": "agent",
        "status": "online", "platform": "linux", "capabilities": []});
    let path = "/api/v2/agents/heartbeat";
    call(&hub, "shared", Method::POST, path, Some(beat)).await;
    let new = json!({"title": "Slow backups", "device_ids": ["nas01"]});
    let (status, made) = call(&hub, HUB_TOKEN, Method::POST, INCIDENTS, Some(new)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let path = format!("{INCIDENTS}/{}", made["id"].as_str().expect("id"));
    let note = json!({"text": "The pool is full."});
    let notes = format!("{path}/notes");
    call(&hub, HUB_TOKEN, Method::POST, &notes, Some(note)).await;
    let review = json!({"status": "resolved", "root_cause": "Full pool",
        "action_items": ["Add a disk"], "lessons_learned": "Watch the pool"});
    let (status, _) = call(&hub, HUB_TOKEN, Method::PATCH, &path, Some(review)).await;
    assert_eq!(status, StatusCode::OK);
    let (_, before) = call(&hub, HUB_TOKEN, Method::GET, &path, None).await;
    let export = "/api/v2/backup/export";
    let (_, backup) = call(&hub, HUB_TOKEN, Method::GET, export, None).await;
    drop(hub);

    let hub = start(&db).await;
    let (_, after) = call(&hub, HUB_TOKEN, Method::GET, &path, None).await;
    assert_eq!(after, before);
    assert_eq!(after["action_items"], json!(["Add a disk"]));
    let late = json!({"text": "Written after the backup."});
    call(&hub, HUB_TOKEN, Method::POST, &notes, Some(late)).await;
    let restore = "/api/v2/backup/restore";
    let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, restore, Some(backup)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    drop(hub);

    let hub = start(&db).await;
    let (_, restored) = call(&hub, HUB_TOKEN, Method::GET, &path, None).await;
    assert_eq!(restored, before);
    drop(hub);
    db.cleanup().await;
}
