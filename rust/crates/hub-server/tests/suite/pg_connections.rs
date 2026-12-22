//! Connections and their secrets after a Hub restart on PostgreSQL.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::{AppState, TestHub};
use serde_json::{Value, json};

use crate::fake_servers::{FakeServer, SECRET, TOKEN_ID};
use crate::http_calls::call;
use crate::pki::shared_test_pki;

const HUB_TOKEN: &str = "hub-api-token";
const CONNECTIONS: &str = "/api/v2/connections";

async fn start(pg: &Arc<PostgresStore>, data_key: u8) -> TestHub {
    let state = AppState::with_postgres(Arc::clone(pg), HUB_TOKEN, "shared", false, false);
    let data_key = data_encoding::BASE64.encode(&[data_key; 32]);
    state.key().set(DataKey::parse(&data_key));
    state.hydrate_from_postgres().await.expect("load");
    TestHub::start_with_state(state).await
}

async fn send(hub: &TestHub, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, HUB_TOKEN, method, path, Some(body)).await
}

async fn list(hub: &TestHub) -> Value {
    call(hub, HUB_TOKEN, Method::GET, CONNECTIONS, None).await.1
}

/// Risk: a connection or its change is gone after a restart, the token is readable in the
/// database, a changed data key hides the connection without a reason, or a removed connection
/// leaves its token.
#[tokio::test]
async fn connections_and_their_secrets_survive_a_restart() {
    let db = TestPgDb::from_env("pg19_connections").await;
    let Some(db) = db.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let pg = Arc::new(db.store().clone());
    let pve = FakeServer::proxmox().await;
    let hub = start(&pg, 7).await;
    let ca = std::str::from_utf8(shared_test_pki().ca_pem()).expect("PEM");
    let new = json!({"kind": "proxmox", "name": "Rack", "address": pve.address(),
        "token_id": TOKEN_ID, "secret": SECRET, "ca_cert_pem": ca});
    let (status, added) = send(&hub, Method::POST, CONNECTIONS, new).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    let id = added["id"].as_str().expect("id");
    let path = format!("{CONNECTIONS}/{id}");
    let change = json!({"version": added["version"], "name": "Basement"});
    let (status, saved) = send(&hub, Method::PATCH, &path, change).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    drop(hub);
    let secrets = &labtether_hub_server::PgHubRepos::from_store(&pg).secrets;
    let sealed = secrets.get_secret("connection", id).await;
    let sealed = sealed.expect("query").expect("saved").ciphertext;
    assert!(
        !sealed
            .windows(8)
            .any(|part| part == &SECRET.as_bytes()[..8])
    );

    let hub = start(&pg, 7).await;
    let after = list(&hub).await;
    assert_eq!(after[0]["name"], "Basement");
    assert_eq!(after[0]["version"], saved["version"]);
    let (_, tested) = send(&hub, Method::POST, &format!("{path}/test"), json!({})).await;
    assert_eq!(tested["ok"], true, "{tested}");
    drop(hub);

    let hub = start(&pg, 8).await;
    let locked = list(&hub).await;
    assert_eq!(locked[0]["reachable"], false);
    let error = locked[0]["error"].as_str().expect("reason");
    assert!(error.contains("cannot be read"), "{error}");
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let left = secrets.get_secret("connection", id).await;
    assert!(left.expect("query").is_none());
    drop(hub);

    let hub = start(&pg, 7).await;
    assert_eq!(list(&hub).await, json!([]));
    db.cleanup().await;
}
