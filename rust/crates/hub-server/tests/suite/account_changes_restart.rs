//! New passwords and roles after a Hub restart, on both databases.

use std::path::PathBuf;
use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::SqliteStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;
use serde_json::json;

use crate::http_calls::call;
use crate::people::{HUB_TOKEN, PASSWORD, create_owner, password, post, sign_in};

const NEW: &str = "battery staple 43";

/// Risk: after a restart the old password or an ended sign-in works again, or somebody is an
/// admin again.
async fn changes_survive_a_restart(start: impl AsyncFn() -> TestHub) {
    let hub = start().await;
    create_owner(&hub, "demo").await;
    let (here, elsewhere) = (sign_in(&hub, "demo").await, sign_in(&hub, "demo").await);
    let body = json!({"username": "anna", "role": "admin", "password": PASSWORD});
    let (_, anna) = post(&hub, &here, "/api/v2/users", body).await;
    let anna = anna["id"].as_str().expect("id").to_owned();
    let annas = sign_in(&hub, "anna").await;

    let body = json!({"current_password": PASSWORD, "new_password": NEW});
    let (status, answer) = post(&hub, &here, "/api/v2/auth/password", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    for (what, body) in [
        ("password", json!({"password": NEW})),
        ("role", json!({"role": "viewer"})),
    ] {
        let path = format!("/api/v2/users/{anna}/{what}");
        let (status, answer) = call(&hub, &here, Method::PUT, &path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    drop(hub);

    let hub = start().await;
    let me = "/api/v2/auth/me";
    for (session, expected) in [
        (&here, StatusCode::OK),
        (&elsewhere, StatusCode::UNAUTHORIZED),
        (&annas, StatusCode::UNAUTHORIZED),
    ] {
        assert_eq!(call(&hub, session, Method::GET, me, None).await.0, expected);
    }
    for name in ["demo", "anna"] {
        let (status, _) = password(&hub, name, PASSWORD).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{name}");
        let (status, _) = password(&hub, name, NEW).await;
        assert_eq!(status, StatusCode::OK, "{name}");
    }
    let (_, signed_in) = password(&hub, "anna", NEW).await;
    assert_eq!(signed_in["role"], "viewer");
}

#[tokio::test]
async fn on_postgresql() {
    let Some(db) = TestPgDb::from_env("pg19_account_changes")
        .await
        .expect("test db")
    else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let pg = Arc::new(db.store().clone());
    changes_survive_a_restart(async || {
        TestHub::start_with_postgres(Arc::clone(&pg), HUB_TOKEN, "shared").await
    })
    .await;
    db.cleanup().await;
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn on_sqlite() {
    let name = format!("labtether-account-changes-{}", std::process::id());
    let folder = Folder(std::env::temp_dir().join(name));
    std::fs::create_dir_all(&folder.0).expect("folder");
    let url = format!("sqlite://{}", folder.0.join("hub.db").display());
    changes_survive_a_restart(async || {
        let store = SqliteStore::connect_and_migrate(&url).await.expect("open");
        TestHub::start_with_sqlite(Arc::new(store), HUB_TOKEN, "shared").await
    })
    .await;
}
