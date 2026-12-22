//! Accounts, API keys and device credentials after a Hub restart on PostgreSQL.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;
use serde_json::json;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";

async fn start(pg: &Arc<PostgresStore>) -> TestHub {
    TestHub::start_with_postgres(Arc::clone(pg), HUB_TOKEN, "shared").await
}

/// Risk: after a restart nobody can sign in, a revoked key or device works again, or the
/// enrollment token of a device that already joined is accepted once more.
#[tokio::test]
async fn access_and_its_removal_survive_a_restart() {
    let Some(db) = TestPgDb::from_env("pg19_access").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let pg = Arc::new(db.store().clone());

    let hub = start(&pg).await;
    let owner = json!({"username": "demo", "password": PASSWORD});
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/auth/setup",
        Some(owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let mut keys = Vec::new();
    for name in ["kept", "removed"] {
        let body = json!({"name": name, "role": "viewer", "scopes": ["assets:read"]});
        let (status, key) = call(
            &hub,
            HUB_TOKEN,
            Method::POST,
            "/api/v2/api-keys",
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{key}");
        keys.push(key);
    }
    let path = format!("/api/v2/api-keys/{}", keys[1]["id"].as_str().expect("id"));
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let body = Some(json!({"label": "nas01"}));
    let (_, token) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/enrollment/tokens",
        body,
    )
    .await;
    let token = token["token"].as_str().expect("token").to_owned();
    let access = hub.state.access();
    let lost = access
        .admit(&token, "nas01")
        .await
        .expect("join")
        .expect("credential");
    let credential = access
        .admit(&token, "nas01")
        .await
        .expect("join")
        .expect("credential");
    drop(hub);

    let hub = start(&pg).await;
    let access = hub.state.access();
    assert!(access.admit(&lost.0, "nas01").await.is_err());
    assert_eq!(access.admit(&credential.0, "nas01").await, Ok(None));
    drop(hub);

    let hub = start(&pg).await;
    let access = hub.state.access();
    assert!(!access.knows(&token), "the swapped token stays ended");
    let shared = access.admit("shared", "nas01").await;
    assert_eq!(shared.expect_err("enrolled").code, "has_own_key");
    assert_eq!(access.admit(&credential.0, "nas01").await, Ok(None));
    let login = json!({"username": "demo", "password": PASSWORD});
    let (status, _) = call(&hub, "", Method::POST, "/api/v2/auth/login", Some(login)).await;
    assert_eq!(status, StatusCode::OK);
    for (key, expected) in keys.iter().zip([StatusCode::OK, StatusCode::UNAUTHORIZED]) {
        let secret = key["secret"].as_str().expect("secret");
        let (status, _) = call(&hub, secret, Method::GET, "/api/v2/nodes", None).await;
        assert_eq!(status, expected, "{}", key["name"]);
    }
    let path = "/api/v2/enrollment/devices/nas01";
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, path, None).await;
    assert_eq!(status, StatusCode::OK);
    drop(hub);

    let hub = start(&pg).await;
    let access = hub.state.access();
    assert!(!access.knows(&credential.0));
    let shared = access.admit("shared", "nas01").await;
    assert_eq!(shared.expect_err("revoked").code, "enroll_again");
    assert_eq!(access.admit("shared", "nas02").await, Ok(None));
    db.cleanup().await;
}
