//! Deleted actions, alert rules and connections on PostgreSQL, over a restart.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";

async fn start(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url()).await;
    TestHub::start_with_postgres(Arc::new(pg.expect("connect")), HUB_TOKEN, "shared").await
}

async fn send(hub: &TestHub, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, HUB_TOKEN, method, path, Some(body)).await
}

/// Risk: something that was deleted is back after a restart, or its past runs are gone from
/// the audit log.
#[tokio::test]
async fn what_was_deleted_stays_deleted_after_a_restart() {
    let Some(db) = TestPgDb::from_env("pg19_removal").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let hub = start(&db).await;
    for id in ["nas01", "nas02"] {
        let beat = json!({"asset_id": id, "type": "host", "name": id, "source": "agent",
            "status": "online", "platform": "linux", "capabilities": []});
        let path = "/api/v2/agents/heartbeat";
        let (status, answer) = call(&hub, "shared", Method::POST, path, Some(beat)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let steps = json!([{"name": "One", "target": "nas01", "command": "uptime"}]);
    let everything = [
        (
            "/api/v2/actions",
            "/api/v2/actions",
            json!({"name": "Patch", "description": "", "steps": steps}),
        ),
        (
            "/api/v2/alerts/rules",
            "/api/v2/alerts/rules",
            json!({"name": "Hot CPU", "metric": "cpu", "comparator": "gt", "threshold": 90.0,
                "severity": "warning", "enabled": true}),
        ),
        (
            "/api/v2/topology/edges",
            "/api/v2/edges",
            json!({"source_asset_id": "nas01", "target_asset_id": "nas02",
                "relationship_type": "depends_on"}),
        ),
    ];
    let mut ids = Vec::new();
    for (path, _, body) in &everything {
        let (status, saved) = send(&hub, Method::POST, path, body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{path}: {saved}");
        ids.push(saved["id"].as_str().expect("id").to_owned());
    }
    // No device is connected, so this run fails. It is a past run all the same.
    let run = format!("/api/v2/actions/{}/run", ids[0]);
    let (status, _) = send(&hub, Method::POST, &run, json!({})).await;
    assert!(!status.is_success());
    drop(hub);

    let hub = start(&db).await;
    for ((path, list, _), id) in everything.iter().zip(&ids) {
        let (_, saved) = call(&hub, HUB_TOKEN, Method::GET, list, None).await;
        assert_eq!(saved[0]["id"], json!(id), "{list} after a restart");
        let path = format!("{path}/{id}");
        let (status, answer) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {answer}");
    }
    drop(hub);

    let hub = start(&db).await;
    for (_, list, _) in &everything {
        let (status, saved) = call(&hub, HUB_TOKEN, Method::GET, list, None).await;
        assert_eq!((status, saved), (StatusCode::OK, json!([])), "{list}");
    }
    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let runs = audit.as_array().expect("audit").iter();
    let runs =
        runs.filter(|entry| entry["event_type"] == "action.run" && entry["target"] == ids[0]);
    assert_eq!(runs.count(), 1, "{audit}");
    drop(hub);
    db.cleanup().await;
}
