//! End-to-end Hub integration tests for the Unraid GraphQL connection.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use http::Method;
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::fake_docker::{acceptor, serve};
use crate::http_calls::call;
use crate::pki::shared_test_pki;

const HUB_TOKEN: &str = "hub-api-token";
const UNRAID_KEY: &str = "unraid-secret-demo-key-42";
const CONNECTIONS: &str = "/api/v2/connections";
const TEST: &str = "/api/v2/connections/test";

#[derive(Clone)]
struct FakeUnraidState {
    containers: Arc<Mutex<Vec<(String, String, String)>>>,
    vms: Arc<Mutex<Vec<(String, String, String)>>>,
    actions: Arc<Mutex<Vec<String>>>,
}

struct FakeUnraidServer {
    addr: SocketAddr,
    task: JoinHandle<()>,
    actions: Arc<Mutex<Vec<String>>>,
}

impl FakeUnraidServer {
    async fn start() -> Self {
        let state = FakeUnraidState {
            containers: Arc::new(Mutex::new(vec![
                (
                    "ct:plex".to_owned(),
                    "/plex".to_owned(),
                    "RUNNING".to_owned(),
                ),
                (
                    "ct:immich".to_owned(),
                    "/immich".to_owned(),
                    "EXITED".to_owned(),
                ),
            ])),
            vms: Arc::new(Mutex::new(vec![
                (
                    "vm:haos".to_owned(),
                    "haos".to_owned(),
                    "RUNNING".to_owned(),
                ),
                (
                    "vm:labwin".to_owned(),
                    "labwin".to_owned(),
                    "SHUTOFF".to_owned(),
                ),
            ])),
            actions: Arc::new(Mutex::new(Vec::new())),
        };
        let actions = Arc::clone(&state.actions);
        let app = Router::new()
            .route("/graphql", post(handle_graphql))
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(serve(listener, app, Some(acceptor(false))));
        Self {
            addr,
            task,
            actions,
        }
    }

    fn address(&self) -> String {
        format!("https://{}", self.addr)
    }

    fn actions(&self) -> Vec<String> {
        self.actions.lock().expect("actions").clone()
    }
}

impl Drop for FakeUnraidServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn handle_graphql(
    State(state): State<FakeUnraidState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let key = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    if key != Some(UNRAID_KEY) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let query = body["query"].as_str().unwrap_or_default();
    let var_id = body["variables"]["id"].as_str().unwrap_or_default();

    if query.contains("mutation") && query.contains("vm {") {
        let new_state = if query.contains("forceStop") || query.contains("stop(") {
            "SHUTOFF"
        } else {
            "RUNNING"
        };
        state
            .actions
            .lock()
            .expect("actions")
            .push(format!("vm:{new_state}:{var_id}"));
        let mut vms = state.vms.lock().expect("vms");
        if let Some(vm) = vms.iter_mut().find(|v| v.0 == var_id) {
            vm.2 = new_state.to_owned();
        }
        return Json(json!({ "data": { "vm": { "ok": true } } })).into_response();
    }

    if query.contains("mutation") && query.contains("docker {") {
        let new_state = if query.contains("stop(") {
            "EXITED"
        } else {
            "RUNNING"
        };
        state
            .actions
            .lock()
            .expect("actions")
            .push(format!("docker:{new_state}:{var_id}"));
        let mut containers = state.containers.lock().expect("containers");
        if let Some(ct) = containers.iter_mut().find(|c| c.0 == var_id) {
            ct.2 = new_state.to_owned();
        }
        return Json(json!({
            "data": { "docker": { "stop": { "id": var_id, "state": new_state } } }
        }))
        .into_response();
    }

    if query.contains("docker {") {
        let containers = state.containers.lock().expect("containers");
        let list: Vec<Value> = containers
            .iter()
            .map(|(id, name, st)| {
                json!({
                    "id": id,
                    "names": [name],
                    "image": "ghcr.io/example/app:latest",
                    "state": st,
                    "status": if st == "RUNNING" { "Up 2 days" } else { "Exited (0)" },
                    "ports": [{"privatePort": 32400, "publicPort": 32400, "type": "TCP"}]
                })
            })
            .collect();
        return Json(json!({ "data": { "docker": { "containers": list } } })).into_response();
    }

    if query.contains("vms {") {
        let vms = state.vms.lock().expect("vms");
        let list: Vec<Value> = vms
            .iter()
            .map(|(id, name, st)| json!({ "id": id, "name": name, "state": st }))
            .collect();
        return Json(json!({ "data": { "vms": { "domains": list } } })).into_response();
    }

    Json(json!({
        "data": {
            "info": {
                "os": { "hostname": "tower01", "distro": "Unraid", "release": "7.1.0" },
                "versions": { "core": { "unraid": "7.1.0" } }
            },
            "array": {
                "state": "STARTED",
                "capacity": { "kilobytes": { "free": "4000000", "used": "6000000", "total": "10000000" } },
                "disks": [{ "name": "disk1", "device": "sdb", "status": "DISK_OK", "temp": 34, "numErrors": 0, "fsUsed": 6000000, "fsSize": 10000000, "type": "DATA" }],
                "caches": [{ "name": "nvme-cache", "device": "nvme0n1", "status": "DISK_OK", "temp": 41, "numErrors": 0, "fsUsed": 200000, "fsSize": 1000000, "type": "CACHE" }],
                "parities": [{ "name": "parity", "device": "sda", "status": "DISK_OK", "temp": 35, "numErrors": 0, "type": "PARITY" }]
            },
            "disks": [
                { "device": "/dev/sda", "name": "Parity Drive", "vendor": "Demo", "size": 8000000000000u64, "temperature": 35, "smartStatus": "OK", "interfaceType": "SATA" },
                { "device": "/dev/sdc", "name": "Warm Disk", "vendor": "Demo", "size": 4000000000000u64, "temperature": 49, "smartStatus": "FAILING", "interfaceType": "SATA" }
            ]
        }
    }))
    .into_response()
}

async fn start_hub() -> TestHub {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let key = data_encoding::BASE64.encode(&[9; 32]);
    hub.state.key().set(DataKey::parse(&key));
    hub
}

async fn get_json(hub: &TestHub, path: &str) -> Value {
    let (status, answer) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    answer
}

/// Risk: Unraid connections fail to discover array/SMART/VMs/containers, leak API keys, or fail
/// to route VM and container actions through GraphQL.
#[tokio::test]
async fn unraid_connection_discovers_storage_vms_containers_and_runs_actions() {
    let unraid = FakeUnraidServer::start().await;
    let hub = start_hub().await;
    let ca = std::str::from_utf8(shared_test_pki().ca_pem()).expect("PEM");
    let draft = json!({
        "kind": "unraid",
        "name": "Unraid NAS",
        "address": unraid.address(),
        "secret": UNRAID_KEY,
        "ca_cert_pem": ca,
    });

    let (status, tested) = call(&hub, HUB_TOKEN, Method::POST, TEST, Some(draft.clone())).await;
    assert_eq!(status, StatusCode::OK, "{tested}");
    assert_eq!(tested["ok"], true, "{tested}");
    assert_eq!(
        tested["found"],
        "Unraid 7.1.0, array started, 2 containers, 2 VMs"
    );

    let (status, added) = call(&hub, HUB_TOKEN, Method::POST, CONNECTIONS, Some(draft)).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    let conn_id = added["id"].as_str().expect("id").to_owned();
    let host_asset_id = format!("unraid:{conn_id}");

    let nodes = get_json(&hub, "/api/v2/nodes").await;
    let find_node = |name: &str| {
        nodes
            .as_array()
            .expect("nodes")
            .iter()
            .find(|n| n["name"] == name)
            .cloned()
            .unwrap_or(Value::Null)
    };
    assert_eq!(find_node("tower01")["status"], "online");
    assert_eq!(find_node("haos")["status"], "online");
    assert_eq!(find_node("labwin")["status"], "stopped");

    let storage = get_json(&hub, "/api/v2/storage").await;
    let volumes = storage.as_array().expect("storage");
    assert_eq!(volumes.len(), 3, "{storage}");
    assert!(
        volumes
            .iter()
            .any(|v| v["name"] == "Array" && v["problem"].is_null())
    );
    assert!(volumes.iter().any(|v| v["name"] == "nvme-cache"));
    assert!(
        volumes
            .iter()
            .any(|v| v["name"] == "Warm Disk" && v["problem"] == "SMART Failing")
    );

    let edges = get_json(&hub, "/api/v2/edges").await;
    let edge_list = edges.as_array().expect("edges");
    assert_eq!(edge_list.len(), 2, "{edges}");
    assert!(
        edge_list
            .iter()
            .all(|e| e["origin"] == "unraid" && e["target_asset_id"] == host_asset_id)
    );

    let haos_id = find_node("haos")["asset_id"]
        .as_str()
        .expect("haos id")
        .to_owned();
    let (status, err) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        &format!("/api/v2/guests/{haos_id}/stop"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{err}");
    let nodes_after = get_json(&hub, "/api/v2/nodes").await;
    let haos_after = nodes_after
        .as_array()
        .expect("nodes")
        .iter()
        .find(|n| n["name"] == "haos")
        .expect("haos");
    assert_eq!(haos_after["status"], "stopped");

    let containers = get_json(&hub, "/api/v2/containers").await;
    let plex = containers
        .as_array()
        .expect("containers")
        .iter()
        .find(|c| c["name"] == "plex")
        .expect("plex");
    assert_eq!(plex["state"], "running");
    assert_eq!(plex["connector_id"], host_asset_id);
    assert_eq!(plex["can_control"], true);

    let detail = get_json(
        &hub,
        &format!("/api/v2/connectors/docker/{host_asset_id}/containers/ct:plex"),
    )
    .await;
    assert_eq!(detail["name"], "plex");
    assert_eq!(detail["can_update"], false);
    assert_eq!(detail["can_remove"], false);

    let usage = get_json(
        &hub,
        &format!("/api/v2/connectors/docker/{host_asset_id}/containers/ct:plex/usage"),
    )
    .await;
    assert_eq!(usage["running"], false);

    let (status, resp) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        &format!("/api/v2/connectors/docker/{host_asset_id}/containers/ct:plex/stop"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    let containers_after = get_json(&hub, "/api/v2/containers").await;
    let plex_after = containers_after
        .as_array()
        .expect("containers")
        .iter()
        .find(|c| c["name"] == "plex")
        .expect("plex");
    assert_eq!(plex_after["state"], "exited");
    assert!(unraid.actions().contains(&"vm:SHUTOFF:vm:haos".to_owned()));
    assert!(
        unraid
            .actions()
            .contains(&"docker:EXITED:ct:plex".to_owned())
    );

    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::DELETE,
        &format!("{CONNECTIONS}/{conn_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for list in [
        CONNECTIONS,
        "/api/v2/nodes",
        "/api/v2/storage",
        "/api/v2/edges",
        "/api/v2/containers",
    ] {
        assert_eq!(get_json(&hub, list).await, json!([]), "{list}");
    }
    let audit = get_json(&hub, "/api/v2/audit").await.to_string();
    assert!(!audit.contains(UNRAID_KEY), "API key leaked into audit");
}
