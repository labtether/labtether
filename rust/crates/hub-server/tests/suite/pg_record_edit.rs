//! Changed and deleted records on PostgreSQL, over restarts.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::http_calls::call;
use crate::record_kinds::{holds, kinds, on_version};

const HUB_TOKEN: &str = "hub-api-token";

async fn start(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url()).await;
    TestHub::start_with_postgres(Arc::new(pg.expect("connect")), HUB_TOKEN, "shared").await
}

async fn send(hub: &TestHub, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, HUB_TOKEN, method, path, Some(body)).await
}

async fn list(hub: &TestHub, path: &str) -> Value {
    call(hub, HUB_TOKEN, Method::GET, path, None).await.1
}

/// Risk: a change is only in memory, or comes back half after a restart, or a deleted record
/// comes back.
#[tokio::test]
async fn changes_and_deletions_survive_a_restart() {
    let db = TestPgDb::from_env("pg19_record_edit").await;
    let Some(db) = db.expect("test db") else {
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
    for kind in kinds() {
        let (status, new) = send(&hub, Method::POST, kind.path, kind.new).await;
        assert_eq!(status, StatusCode::CREATED, "{}: {new}", kind.path);
        let path = format!("{}/{}", kind.path, new["id"].as_str().expect("id"));
        let change = on_version(&new, &kind.change);
        let (status, saved) = send(&hub, Method::PATCH, &path, change).await;
        assert_eq!(status, StatusCode::OK, "{path}: {saved}");
    }
    drop(hub);

    let hub = start(&db).await;
    for kind in kinds() {
        let all = list(&hub, kind.list).await;
        assert_eq!(
            all.as_array().map(Vec::len),
            Some(1),
            "{}: {all}",
            kind.path
        );
        let saved = &all[0];
        assert!(holds(saved, &kind.change), "{}: {saved}", kind.path);
        let path = format!("{}/{}", kind.path, saved["id"].as_str().expect("id"));
        // The version is the same as before the restart, so an open form can still be saved.
        let change = on_version(saved, &kind.change);
        let (status, answer) = send(&hub, Method::PATCH, &path, change).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        assert_eq!(answer["version"], saved["version"], "{path}");
        let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}");
    }
    drop(hub);

    let hub = start(&db).await;
    for kind in kinds() {
        assert_eq!(list(&hub, kind.list).await, json!([]), "{}", kind.path);
    }
}
