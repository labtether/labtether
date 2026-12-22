//! Restoring a backup through the API of a running Hub on PostgreSQL.

use std::sync::Arc;
use std::time::Duration;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";

/// Every start has its own pool, because the Hub closes its pool after a restore.
async fn start(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url()).await;
    TestHub::start_with_postgres(Arc::new(pg.expect("connect")), HUB_TOKEN, "shared").await
}

async fn add_user(hub: &TestHub, name: &str) -> Value {
    let body = json!({"username": name, "role": "operator", "password": PASSWORD});
    let (status, user) = call(hub, HUB_TOKEN, Method::POST, "/api/v2/users", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{user}");
    user
}

async fn names(hub: &TestHub) -> Vec<Value> {
    let (status, users) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/users", None).await;
    assert_eq!(status, StatusCode::OK, "{users}");
    let users = users.as_array().expect("list");
    users.iter().map(|user| user["username"].clone()).collect()
}

/// Risk: after a restore the Hub goes on with the accounts it had in memory, lets removed
/// people in, and overwrites what was restored.
#[tokio::test]
async fn a_restored_backup_counts_from_the_next_start_and_is_not_overwritten() {
    let Some(db) = TestPgDb::from_env("pg19_restore").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let hub = start(&db).await;
    add_user(&hub, "alice").await;
    let export = "/api/v2/backup/export";
    let (status, backup) = call(&hub, HUB_TOKEN, Method::GET, export, None).await;
    assert_eq!(status, StatusCode::OK);
    let later = add_user(&hub, "bob").await;
    let login = json!({"username": "bob", "password": PASSWORD});
    let path = "/api/v2/auth/login";
    let (_, session) = call(&hub, "", Method::POST, path, Some(login.clone())).await;
    let session = session["token"].as_str().expect("session").to_owned();

    let restore = "/api/v2/backup/restore";
    let broken = Some(json!({"format_version": 99}));
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, restore, broken).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(names(&hub).await, ["alice", "bob"], "still works");

    let body = Some(backup.clone());
    let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, restore, body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["restart_required"], true);
    let told = tokio::time::timeout(Duration::from_secs(5), hub.state.restore_hold().restored());
    told.await.expect("the workers are told to stop");

    let disable = format!(
        "/api/v2/users/{}/disable",
        later["id"].as_str().expect("id")
    );
    for (token, method, path, body) in [
        (HUB_TOKEN, Method::GET, "/api/v2/users", None),
        (HUB_TOKEN, Method::POST, disable.as_str(), None),
        (HUB_TOKEN, Method::POST, restore, Some(backup)),
        (session.as_str(), Method::GET, "/api/v2/nodes", None),
        ("", Method::POST, path, Some(login)),
        ("shared", Method::GET, "/api/v2/agents/ws", None),
    ] {
        let (status, refused) = call(&hub, token, method, path, body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {refused}");
        assert_eq!(refused["code"], "restart_required");
        assert_eq!(
            refused["error"],
            "A backup was restored. Restart the Hub to use it."
        );
    }
    let (status, _) = call(&hub, "", Method::GET, "/healthz", None).await;
    assert_eq!(status, StatusCode::OK);
    drop(hub);

    let hub = start(&db).await;
    assert_eq!(names(&hub).await, ["alice"]);
    let (status, _) = call(&hub, &session, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    assert!(audit.to_string().contains("backup.restore"));
    drop(hub);
    db.cleanup().await;
}

/// Risk: the app says "signed out", but the session is still valid in the database and
/// works again after a restart.
#[tokio::test]
async fn a_sign_out_that_was_not_saved_is_not_reported_as_done() {
    let Some(db) = TestPgDb::from_env("pg19_signout").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let hub = start(&db).await;
    add_user(&hub, "alice").await;
    let login = json!({"username": "alice", "password": PASSWORD});
    let path = "/api/v2/auth/login";
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let (_, session) = call(&hub, "", Method::POST, path, Some(login.clone())).await;
        sessions.push(session["token"].as_str().expect("session").to_owned());
    }
    let logout = "/api/v2/auth/logout";
    let (status, _) = call(&hub, &sessions[0], Method::POST, logout, None).await;
    assert_eq!(status, StatusCode::OK);

    let pool = hub.state.pg_repos().expect("postgres").pool().clone();
    pool.close().await;
    let (status, refused) = call(&hub, &sessions[1], Method::POST, logout, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
    let me = "/api/v2/auth/me";
    let (status, _) = call(&hub, &sessions[1], Method::GET, me, None).await;
    assert_eq!(status, StatusCode::OK, "it can be tried again");
    drop(hub);

    let hub = start(&db).await;
    for (session, expected) in sessions.iter().zip([401, 200]) {
        let (status, _) = call(&hub, session, Method::GET, me, None).await;
        assert_eq!(status.as_u16(), expected);
    }
    drop(hub);
    db.cleanup().await;
}
