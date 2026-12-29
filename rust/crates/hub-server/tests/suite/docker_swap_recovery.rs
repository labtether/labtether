//! Crash recovery for Docker container updates interrupted by a Hub restart.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use data_encoding::BASE64;
use http::{Method, StatusCode};
use labtether_hub_db::SqliteStore;
use labtether_hub_db::pg_container_swaps::PgPendingSwapRow;
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::{AppState, PgHubRepos, TestHub};
use serde_json::json;

use crate::fake_engine::Engine;
use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const SHARED: &str = "shared-agent-token";
const HOSTS: &str = "/api/v2/connectors/docker";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "labtether-swap-recovery-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn start_sqlite(store: Arc<SqliteStore>) -> TestHub {
    let state = AppState::with_sqlite(store, HUB_TOKEN, SHARED, false, false);
    state.key().set(DataKey::parse(&BASE64.encode(&[5; 32])));
    state.hydrate_from_postgres().await.expect("hydrate");
    TestHub::start_with_state(state).await
}

async fn register_host(hub: &TestHub, address: &str) {
    let body = json!({"name": "docker01", "address": address});
    let (status, answer) = call(hub, HUB_TOKEN, Method::POST, HOSTS, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
}

/// Risk: the Hub dies mid-swap and leaves a stopped `<name>-old-…` backup container or a
/// `<name>-old-…-new` replacement behind, or leaves the service down after restart.
#[tokio::test]
async fn startup_recovers_all_interrupted_container_swap_states() {
    let dir = TempDir::new("all-states");
    let url = format!("sqlite://{}", dir.0.join("hub.db").display());
    let store = Arc::new(
        SqliteStore::connect_and_migrate(&url)
            .await
            .expect("sqlite"),
    );
    let engine = Engine::default();
    let docker = engine.start().await;

    // Seed initial Hub with Docker host registered in SQLite.
    let hub = start_sqlite(Arc::clone(&store)).await;
    register_host(&hub, &docker.address()).await;
    drop(hub);

    // Unrelated user container whose name happens to contain `-old-`: must never be touched.
    let unrelated = engine.add_stopped("legacy-old-1234", "busybox:1", json!({}));

    // Case 1: Hub died right after the new container started cleanly, before deleting old backup.
    let old_done = engine.add_stopped("api-old-aaaa1111", "api:1", json!({}));
    let new_done = engine.add_running("api", "api:2", json!({}));

    // Case 2: Hub died after renaming old -> aside and new -> web, but new never started.
    let old_mid = engine.add_stopped("web-old-bbbb2222", "web:1", json!({}));
    let new_mid = engine.add_stopped("web", "web:2", json!({}));

    // Case 3: Hub died right after creating `-new` (before `new_id` was even saved to DB).
    let old_early = engine.add_running("cache", "redis:7", json!({}));
    let _new_early = engine.add_stopped("cache-old-cccc3333-new", "redis:8", json!({}));

    let repos = PgHubRepos::from_sqlite(&store);
    for row in [
        PgPendingSwapRow {
            id: "api-old-aaaa1111".to_owned(),
            connector_id: "docker01".to_owned(),
            host_name: "docker01".to_owned(),
            container_name: "api".to_owned(),
            old_id: old_done.clone(),
            new_id: Some(new_done.clone()),
            aside_name: "api-old-aaaa1111".to_owned(),
            was_running: true,
            actor: "admin".to_owned(),
            started_unix: 100,
        },
        PgPendingSwapRow {
            id: "web-old-bbbb2222".to_owned(),
            connector_id: "docker01".to_owned(),
            host_name: "docker01".to_owned(),
            container_name: "web".to_owned(),
            old_id: old_mid.clone(),
            new_id: Some(new_mid.clone()),
            aside_name: "web-old-bbbb2222".to_owned(),
            was_running: true,
            actor: "admin".to_owned(),
            started_unix: 101,
        },
        PgPendingSwapRow {
            id: "cache-old-cccc3333".to_owned(),
            connector_id: "docker01".to_owned(),
            host_name: "docker01".to_owned(),
            container_name: "cache".to_owned(),
            old_id: old_early.clone(),
            new_id: None,
            aside_name: "cache-old-cccc3333".to_owned(),
            was_running: true,
            actor: "admin".to_owned(),
            started_unix: 102,
        },
    ] {
        repos
            .secrets
            .insert_pending_swap(&row)
            .await
            .expect("insert pending swap");
    }

    // Restart Hub: startup hydration recovers all 3 interrupted swaps automatically.
    let hub = start_sqlite(Arc::clone(&store)).await;

    let mut remaining: Vec<(String, String, bool)> = engine
        .containers()
        .into_iter()
        .map(|c| (c.name, c.id, c.running))
        .collect();
    remaining.sort();
    let mut expected = vec![
        ("api".to_owned(), new_done, true),
        ("cache".to_owned(), old_early, true),
        ("legacy-old-1234".to_owned(), unrelated, false),
        ("web".to_owned(), old_mid, true),
    ];
    expected.sort();
    assert_eq!(remaining, expected);

    // Pending swaps table is now completely empty.
    let left = repos
        .secrets
        .list_pending_swaps()
        .await
        .expect("list pending");
    assert!(left.is_empty(), "{left:?}");

    // Audit log records every recovery.
    let (status, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    assert_eq!(status, StatusCode::OK);
    let recovered: Vec<&str> = audit
        .as_array()
        .expect("audit array")
        .iter()
        .filter(|entry| entry["event_type"] == "container.update.recovered")
        .filter_map(|entry| entry["target"].as_str())
        .collect();
    assert_eq!(recovered.len(), 3, "{audit}");
}

/// Risk: if a Docker host is unreachable when the Hub restarts, recovery either fails startup or
/// prematurely drops the pending swap record instead of retrying later.
#[tokio::test]
async fn offline_host_keeps_pending_swap_until_reachable() {
    let dir = TempDir::new("offline");
    let url = format!("sqlite://{}", dir.0.join("hub.db").display());
    let store = Arc::new(
        SqliteStore::connect_and_migrate(&url)
            .await
            .expect("sqlite"),
    );
    let engine = Engine::default();
    let docker = engine.start().await;

    let hub = start_sqlite(Arc::clone(&store)).await;
    register_host(&hub, &docker.address()).await;
    drop(hub);

    let old_id = engine.add_stopped("app-old-dddd4444", "app:1", json!({}));
    let new_id = engine.add_running("app", "app:2", json!({}));
    let repos = PgHubRepos::from_sqlite(&store);
    repos
        .secrets
        .insert_pending_swap(&PgPendingSwapRow {
            id: "app-old-dddd4444".to_owned(),
            connector_id: "docker01".to_owned(),
            host_name: "docker01".to_owned(),
            container_name: "app".to_owned(),
            old_id,
            new_id: Some(new_id),
            aside_name: "app-old-dddd4444".to_owned(),
            was_running: true,
            actor: "admin".to_owned(),
            started_unix: 200,
        })
        .await
        .expect("insert");

    // Take Docker down before restart: Hub still boots and preserves the pending swap row.
    docker.go_down().await;
    let hub = start_sqlite(Arc::clone(&store)).await;
    let left = repos.secrets.list_pending_swaps().await.expect("list");
    assert_eq!(left.len(), 1, "pending swap must survive unreachable host");
    drop(hub);
}
