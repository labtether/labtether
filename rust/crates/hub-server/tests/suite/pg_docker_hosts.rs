//! Docker hosts after a Hub restart on PostgreSQL.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::{AppState, TestHub};
use serde_json::{Value, json};

use crate::fake_docker::{FakeDocker, PLEX, STUCK};
use crate::http_calls::call;
use crate::pki::shared_test_pki;

const HUB_TOKEN: &str = "hub-api-token";
const HOSTS: &str = "/api/v2/connectors/docker";

async fn start(pg: &Arc<PostgresStore>, data_key: u8) -> TestHub {
    let state = AppState::with_postgres(Arc::clone(pg), HUB_TOKEN, "shared", false, false);
    let data_key = data_encoding::BASE64.encode(&[data_key; 32]);
    state.connectors().set_data_key(DataKey::parse(&data_key));
    state.hydrate_from_postgres().await.expect("load");
    TestHub::start_with_state(state).await
}

async fn get(hub: &TestHub, path: &str) -> Value {
    call(hub, HUB_TOKEN, Method::GET, path, None).await.1
}

/// Risk: added hosts are gone after a restart, the client key is readable in the database,
/// a changed data key hides the host without a reason, or a removed host leaves its key.
#[tokio::test]
async fn docker_hosts_and_their_keys_survive_a_restart() {
    let Some(db) = TestPgDb::from_env("pg19_docker").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let pg = Arc::new(db.store().clone());
    let plain = FakeDocker::start(false).await;
    let secure = FakeDocker::start(true).await;
    let pki = shared_test_pki();
    let (cert, key) = pki.client_pems();
    let ca = std::str::from_utf8(pki.ca_pem()).expect("PEM");
    let hub = start(&pg, 7).await;
    for body in [
        json!({"name": "docker01", "address": plain.address()}),
        json!({"name": "docker02", "address": secure.address(), "ca_cert_pem": ca,
            "client_cert_pem": cert, "client_key_pem": key}),
    ] {
        let (status, added) = call(&hub, HUB_TOKEN, Method::POST, HOSTS, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{added}");
    }
    drop(hub);
    let secrets = &labtether_hub_server::PgHubRepos::from_store(&pg).secrets;
    let sealed = secrets.get_secret("docker-host", "docker02").await;
    let sealed = sealed.expect("query").expect("saved").ciphertext;
    assert!(!sealed.windows(11).any(|part| part == b"PRIVATE KEY"));

    let hub = start(&pg, 7).await;
    let containers = get(&hub, "/api/v2/containers").await;
    let containers = containers.as_array().expect("list");
    assert_eq!(containers.len(), 4, "{containers:?}");
    for id in [PLEX, STUCK] {
        assert!(containers.iter().any(|item| item["id"] == id));
    }
    drop(hub);

    plain.go_down().await;
    let hub = start(&pg, 8).await;
    let hosts = get(&hub, "/api/v2/containers/hosts").await;
    assert_eq!(hosts[0]["error"], "No answer from docker01.");
    let error = hosts[1]["error"].as_str().expect("reason");
    assert!(
        error.contains("client key of docker02 cannot be read"),
        "{error}"
    );
    let path = format!("{HOSTS}/docker02");
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let left = secrets.get_secret("docker-host", "docker02").await;
    assert!(left.expect("query").is_none());
    drop(hub);

    let hub = start(&pg, 7).await;
    let hosts = get(&hub, HOSTS).await;
    assert_eq!(hosts.as_array().map(Vec::len), Some(1), "{hosts}");
    db.cleanup().await;
}
