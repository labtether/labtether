//! End-to-end Hub server tests on the default embedded SQLite (WAL) backend:
//! startup/restart hydration, instance locking, live WebSocket alert-ack push,
//! and hot backup export/restore. Runs unconditionally without PostgreSQL.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use http::header::AUTHORIZATION;
use http::{Method, StatusCode};
use labtether_hub_db::{InstanceLock, InstanceLockError, SqliteStore};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const AGENT_TOKEN: &str = "agent-shared-token";
const PASSWORD: &str = "correct horse 42";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "labtether-hub-e2e-{tag}-{}-{nanos}",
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

async fn start_sqlite(url: &str) -> TestHub {
    let store = SqliteStore::connect_and_migrate(url)
        .await
        .expect("connect sqlite");
    TestHub::start_with_sqlite(Arc::new(store), HUB_TOKEN, AGENT_TOKEN).await
}

async fn add_user(hub: &TestHub, name: &str) -> Value {
    let body = json!({"username": name, "role": "operator", "password": PASSWORD});
    let (status, user) = call(hub, HUB_TOKEN, Method::POST, "/api/v2/users", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{user}");
    user
}

async fn usernames(hub: &TestHub) -> Vec<Value> {
    let (status, users) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/users", None).await;
    assert_eq!(status, StatusCode::OK, "{users}");
    users
        .as_array()
        .expect("user list")
        .iter()
        .map(|u| u["username"].clone())
        .collect()
}

/// Risk: embedded SQLite Hub restarts lose hydrated domain state or fail to enforce
/// single-instance locking and hot backup restore semantics.
#[tokio::test]
async fn sqlite_hub_restart_hydration_lock_and_hot_restore_round_trip() {
    let dir = TempDir::new("restore");
    let db_url = format!("sqlite://{}", dir.0.join("hub.db").display());

    let hub = start_sqlite(&db_url).await;
    let lock = InstanceLock::try_acquire(&db_url)
        .await
        .expect("acquire sqlite instance lock");
    hub.state.attach_instance_lock(lock).await;
    assert!(matches!(
        InstanceLock::try_acquire(&db_url).await,
        Err(InstanceLockError::Busy)
    ));

    add_user(&hub, "alice").await;
    let (status, _) = call(
        &hub,
        AGENT_TOKEN,
        Method::POST,
        "/api/v2/agents/heartbeat",
        Some(json!({
            "asset_id": "nas01",
            "name": "NAS 01",
            "status": "online",
            "platform": "linux",
            "capabilities": ["shell", "metrics"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, group) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/groups",
        Some(json!({"name": "Storage", "description": "NAS fleet"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{group}");
    let (status, action) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/actions",
        Some(json!({
            "name": "Check Uptime",
            "description": "Prints uptime",
            "steps": [{"name": "Uptime", "target": "nas01", "command": "uptime"}]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{action}");

    // Export full v2 snapshot, then mutate after backup
    let (status, backup) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/backup/export", None).await;
    assert_eq!(status, StatusCode::OK);
    add_user(&hub, "bob").await;
    assert_eq!(usernames(&hub).await, ["alice", "bob"]);

    // Restore pre-bob snapshot and verify restart_required + lock release
    let (status, answer) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/backup/restore",
        Some(backup),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["restart_required"], true);
    tokio::time::timeout(Duration::from_secs(5), hub.state.restore_hold().restored())
        .await
        .expect("workers told to stop");

    let (status, refused) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/users", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
    assert_eq!(refused["code"], "restart_required");

    let next_lock = InstanceLock::try_acquire(&db_url)
        .await
        .expect("sqlite lock released after restore");
    next_lock.release().await;
    drop(hub);

    // Restart Hub on the same SQLite file and confirm hydrated state
    let hub = start_sqlite(&db_url).await;
    assert_eq!(usernames(&hub).await, ["alice"]);
    let (status, groups) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/groups", None).await;
    assert_eq!(status, StatusCode::OK, "{groups}");
    assert_eq!(groups.as_array().expect("groups").len(), 1);
    let (status, actions) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/actions", None).await;
    assert_eq!(status, StatusCode::OK, "{actions}");
    assert_eq!(actions.as_array().expect("actions").len(), 1);
    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    assert!(audit.to_string().contains("backup.restore"));
}

/// Risk: acknowledging an alert via POST /api/v2/alerts/{id}/ack fails to notify live
/// WebSocket subscribers (Home Assistant / Desktop), leaving stale unacked alerts in UIs.
#[tokio::test]
async fn sqlite_alert_ack_publishes_alert_changed_over_events_ws() {
    let store = SqliteStore::in_memory().await.expect("in-memory sqlite");
    let hub = TestHub::start_with_sqlite(Arc::new(store), HUB_TOKEN, AGENT_TOKEN).await;

    // Seed an active alert via degraded heartbeat
    let (status, _) = call(
        &hub,
        AGENT_TOKEN,
        Method::POST,
        "/api/v2/agents/heartbeat",
        Some(json!({
            "asset_id": "nas01",
            "name": "NAS 01",
            "status": "degraded",
            "platform": "linux",
            "capabilities": ["metrics"],
            "alert_summary": "CPU temperature high"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Connect to /api/v2/events/ws as an authenticated API subscriber
    let ws_url = format!("ws://{}/api/v2/events/ws", hub.addr);
    let mut req = ws_url.into_client_request().expect("ws request");
    req.headers_mut().insert(
        AUTHORIZATION,
        format!("Bearer {HUB_TOKEN}").parse().expect("auth header"),
    );
    let tcp = TcpStream::connect(hub.addr).await.expect("tcp connect");
    let (mut ws, _) = client_async(req, tcp).await.expect("ws handshake");

    // Acknowledge the open alert
    let (status, ack) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/alerts/nas01/ack",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ack}");
    assert_eq!(ack["acknowledged"], true);

    // Confirm an alert_changed event with acknowledged=true arrives on /api/v2/events/ws
    let received = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(msg)) = ws.next().await {
            if let Message::Text(text) = msg {
                let parsed: Value = serde_json::from_str(&text).expect("valid ws json");
                if parsed["event"] == "alert_changed"
                    && parsed["asset_id"] == "nas01"
                    && parsed["acknowledged"] == true
                {
                    return parsed;
                }
            }
        }
        panic!("events ws closed before alert_changed arrived");
    })
    .await
    .expect("timed out waiting for alert_changed event");

    assert_eq!(received["active"], true);
    assert!(
        !received["summary"].as_str().unwrap_or_default().is_empty(),
        "expected non-empty alert summary: {received}"
    );
}
