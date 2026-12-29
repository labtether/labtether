//! Loopback GraphQL integration tests for [`labtether_connector_storage::UnraidClient`].

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use labtether_connector_storage::{
    StorageError, UnraidClient, UnraidContainerAction, UnraidVmAction,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const API_KEY: &str = "unraid-test-key-123";

#[derive(Default)]
struct FakeUnraid {
    mutations: Mutex<Vec<(String, Value)>>,
    block_vms: Mutex<bool>,
}

async fn graphql(
    State(state): State<Arc<FakeUnraid>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if key != API_KEY {
        return (
            StatusCode::OK,
            Json(json!({
                "data": null,
                "errors": [{"message": "Unauthorized", "extensions": {"code": "UNAUTHENTICATED"}}]
            })),
        );
    }
    let query = body["query"].as_str().unwrap_or_default();
    let variables = body["variables"].clone();
    if query.starts_with("mutation") {
        state
            .mutations
            .lock()
            .unwrap()
            .push((query.to_owned(), variables));
        if query.contains("setState") {
            return (
                StatusCode::OK,
                Json(json!({"data": {"array": {"setState": {"state": "STARTED"}}}})),
            );
        }
        if query.contains("docker") {
            return (
                StatusCode::OK,
                Json(
                    json!({"data": {"docker": {"start": {"id": "container:plex", "state": "RUNNING"}}}}),
                ),
            );
        }
        return (
            StatusCode::OK,
            Json(json!({"data": {"vm": {"start": true}}})),
        );
    }
    if query.contains("docker {") {
        return (
            StatusCode::OK,
            Json(json!({
                "data": {
                    "docker": {
                        "containers": [{
                            "id": "container:plex",
                            "names": ["/plex"],
                            "image": "plexinc/pms-docker:latest",
                            "state": "RUNNING",
                            "status": "Up 2 days",
                            "ports": [{"privatePort": 32400, "publicPort": 32400, "type": "TCP"}]
                        }]
                    }
                }
            })),
        );
    }
    if query.contains("vms {") {
        if *state.block_vms.lock().unwrap() {
            return (
                StatusCode::OK,
                Json(json!({
                    "data": null,
                    "errors": [{"message": "VM manager disabled"}]
                })),
            );
        }
        return (
            StatusCode::OK,
            Json(json!({
                "data": {
                    "vms": {
                        "domains": [
                            {"id": "vm:win11", "name": "Windows 11", "state": "RUNNING"},
                            {"id": "vm:ubuntu", "name": "Ubuntu Lab", "state": "SHUTOFF"}
                        ]
                    }
                }
            })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "data": {
                "info": {
                    "os": {"hostname": "tower", "distro": "Unraid", "release": "7.2.0"},
                    "versions": {"core": {"unraid": "7.2.0"}}
                },
                "array": {
                    "state": "STARTED",
                    "capacity": {"kilobytes": {"free": "2000000", "used": "1000000", "total": "3000000"}},
                    "disks": [{
                        "name": "disk1", "device": "sda", "status": "DISK_OK",
                        "temp": 34, "numErrors": 0, "fsUsed": "1000000", "fsSize": "3000000", "type": "DATA"
                    }],
                    "caches": [{
                        "name": "cache", "device": "nvme0n1", "status": "DISK_OK",
                        "temp": 41, "numErrors": 0, "fsUsed": "100", "fsSize": "500", "type": "CACHE"
                    }],
                    "parities": [{
                        "name": "parity", "device": "sdb", "status": "DISK_OK",
                        "temp": 35, "numErrors": 0, "type": "PARITY"
                    }]
                },
                "disks": [{
                    "device": "/dev/sda", "name": "ST12000", "vendor": "Seagate",
                    "size": 12000000000000u64, "temperature": 34,
                    "smartStatus": "OK", "interfaceType": "SATA"
                }]
            }
        })),
    )
}

async fn start_server(state: Arc<FakeUnraid>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Router::new()
        .route("/graphql", post(graphql))
        .with_state(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

/// Risk: Unraid GraphQL auth fails silently, leaks the API key in Debug, breaks when optional
/// VM/Docker services are off, or interpolates IDs unsafely into GraphQL mutations.
#[tokio::test]
async fn unraid_client_queries_snapshot_runs_mutations_and_redacts_api_key() {
    let state = Arc::new(FakeUnraid::default());
    let url = start_server(Arc::clone(&state)).await;

    let bad = UnraidClient::new(&url, "wrong-key", false).expect("client");
    assert!(!format!("{bad:?}").contains("wrong-key"));
    assert!(matches!(
        bad.snapshot().await,
        Err(StorageError::Unauthorized)
    ));

    let client = UnraidClient::new(&format!("{url}/graphql"), API_KEY, false).expect("client");
    assert!(!format!("{client:?}").contains(API_KEY));

    let snap = client.snapshot().await.expect("snapshot");
    assert_eq!(snap.hostname, "tower");
    assert_eq!(snap.version, "7.2.0");
    assert_eq!(snap.array_state, "STARTED");
    let cap = snap.array_capacity.expect("capacity");
    assert_eq!(cap.used_bytes, Some(1_000_000 * 1024));
    assert_eq!(cap.total_bytes, Some(3_000_000 * 1024));
    assert_eq!(snap.containers.len(), 1);
    assert_eq!(snap.containers[0].id, "container:plex");
    assert_eq!(snap.vms.len(), 2);
    assert_eq!(snap.physical_disks[0].smart_status, "OK");

    // Disabled VM manager still returns core array + Docker cleanly.
    *state.block_vms.lock().unwrap() = true;
    let partial = client.snapshot().await.expect("partial snapshot");
    assert_eq!(partial.array_state, "STARTED");
    assert_eq!(partial.containers.len(), 1);
    assert!(partial.vms.is_empty());

    // Mutations pass IDs via GraphQL variables and reject injection attempts.
    assert!(matches!(
        client
            .vm_action("vm:bad\" ) { evil }", UnraidVmAction::Start)
            .await,
        Err(StorageError::InvalidInput(_))
    ));
    client
        .vm_action("vm:win11", UnraidVmAction::Start)
        .await
        .expect("vm start");
    client
        .container_action("container:plex", UnraidContainerAction::Restart)
        .await
        .expect("container restart");
    let array_state = client.set_array_state(true).await.expect("array start");
    assert_eq!(array_state, "STARTED");

    let recorded = state.mutations.lock().unwrap();
    assert_eq!(recorded.len(), 3);
    assert_eq!(recorded[0].1, json!({"id": "vm:win11"}));
    assert_eq!(recorded[1].1, json!({"id": "container:plex"}));
    assert_eq!(recorded[2].1, json!({"input": {"desiredState": "START"}}));
}
