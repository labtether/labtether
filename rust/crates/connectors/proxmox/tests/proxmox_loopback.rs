//! Loopback HTTP integration tests for [`labtether_connector_proxmox`].

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use labtether_connector_proxmox::{
    GuestKind, MAX_RESPONSE_BYTES, PowerAction, ProxmoxClient, ProxmoxConfig, ProxmoxError,
    ProxmoxSnapshot,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::form_urlencoded;

const TOKEN_ID: &str = "demo@pve!token";
const TOKEN_SECRET: &str = "example-secret-value";
const EXPECTED_AUTH: &str = "PVEAPIToken=demo@pve!token=example-secret-value";

#[derive(Clone)]
struct MockState {
    snapshots: Arc<Mutex<Vec<ProxmoxSnapshot>>>,
    events: Arc<Mutex<Vec<String>>>,
}

impl MockState {
    fn new() -> Self {
        Self {
            snapshots: Arc::new(Mutex::new(Vec::new())),
            events: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn record(&self, entry: String) {
        self.events.lock().expect("lock events").push(entry);
    }
}

fn verify_auth(headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    let matches = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == EXPECTED_AUTH);
    if matches {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "message": "invalid api token" })),
        ))
    }
}

async fn list_nodes(
    State(state): State<MockState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    state.record("GET /nodes".to_owned());
    Ok(Json(json!({
        "data": [{
            "node": "pve01",
            "status": "online",
            "cpu": 0.14,
            "maxcpu": 16,
            "mem": 4294967296_u64,
            "maxmem": 68719476736_u64,
            "uptime": 86400_u64
        }]
    })))
}

async fn list_qemu(
    State(state): State<MockState>,
    Path(node): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    state.record(format!("GET /nodes/{node}/qemu"));
    Ok(Json(json!({
        "data": [{
            "vmid": 100,
            "name": "web-01",
            "status": "running",
            "cpus": 4,
            "mem": 2147483648_u64,
            "maxmem": 4294967296_u64,
            "template": 0
        }]
    })))
}

async fn list_lxc(
    State(state): State<MockState>,
    Path(node): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    state.record(format!("GET /nodes/{node}/lxc"));
    Ok(Json(json!({
        "data": [{
            "vmid": 200,
            "name": "dns-01",
            "status": "running",
            "cpus": 2,
            "template": 0
        }]
    })))
}

async fn list_storage(
    State(state): State<MockState>,
    Path(node): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    state.record(format!("GET /nodes/{node}/storage"));
    Ok(Json(json!({
        "data": [{
            "storage": "local-zfs",
            "type": "zfspool",
            "content": "images,rootdir",
            "active": 1,
            "enabled": 1,
            "shared": 0,
            "used": 10737418240_u64,
            "avail": 96636764160_u64,
            "total": 107374182400_u64
        }]
    })))
}

async fn vm_power(
    State(state): State<MockState>,
    Path((node, kind, vmid, action)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    state.record(format!("POST /nodes/{node}/{kind}/{vmid}/status/{action}"));
    Ok(Json(json!({
        "data": format!("UPID:{node}:0001:0002:0003:{kind}{action}:{vmid}:{TOKEN_ID}:")
    })))
}

async fn list_snapshots(
    State(state): State<MockState>,
    Path((node, kind, vmid)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    state.record(format!("GET /nodes/{node}/{kind}/{vmid}/snapshot"));
    let list = state.snapshots.lock().expect("lock snapshots").clone();
    Ok(Json(json!({ "data": list })))
}

async fn create_snapshot(
    State(state): State<MockState>,
    Path((node, kind, vmid)): Path<(String, String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    let mut snapname = String::new();
    let mut description = None;
    for (key, value) in form_urlencoded::parse(&body) {
        match key.as_ref() {
            "snapname" => snapname = value.into_owned(),
            "description" => description = Some(value.into_owned()),
            _ => {}
        }
    }
    state.record(format!(
        "POST /nodes/{node}/{kind}/{vmid}/snapshot:{snapname}"
    ));
    state
        .snapshots
        .lock()
        .expect("lock snapshots")
        .push(ProxmoxSnapshot {
            name: snapname,
            description,
            parent: None,
            snaptime: Some(1_766_000_000),
            vmstate: Some(false),
        });
    Ok(Json(json!({
        "data": format!("UPID:{node}:0001:0002:0004:qmsnapshot:{vmid}:{TOKEN_ID}:")
    })))
}

async fn rollback_snapshot(
    State(state): State<MockState>,
    Path((node, kind, vmid, snap)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    state.record(format!(
        "POST /nodes/{node}/{kind}/{vmid}/snapshot/{snap}/rollback"
    ));
    Ok(Json(json!({
        "data": format!("UPID:{node}:0001:0002:0005:qmrollback:{vmid}:{TOKEN_ID}:")
    })))
}

async fn delete_snapshot(
    State(state): State<MockState>,
    Path((node, kind, vmid, snap)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    state.record(format!(
        "DELETE /nodes/{node}/{kind}/{vmid}/snapshot/{snap}"
    ));
    state
        .snapshots
        .lock()
        .expect("lock snapshots")
        .retain(|item| item.name != snap);
    Ok(Json(json!({
        "data": format!("UPID:{node}:0001:0002:0006:qmdelsnapshot:{vmid}:{TOKEN_ID}:")
    })))
}

async fn oversized_nodes(headers: HeaderMap) -> Result<Bytes, (StatusCode, Json<Value>)> {
    verify_auth(&headers)?;
    Ok(Bytes::from(vec![b'a'; MAX_RESPONSE_BYTES + 1]))
}

async fn spawn_server(app: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("read local addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

fn mock_app(state: MockState) -> Router {
    Router::new()
        .route("/api2/json/nodes", get(list_nodes))
        .route("/api2/json/nodes/{node}/qemu", get(list_qemu))
        .route("/api2/json/nodes/{node}/lxc", get(list_lxc))
        .route("/api2/json/nodes/{node}/storage", get(list_storage))
        .route(
            "/api2/json/nodes/{node}/{kind}/{vmid}/status/{action}",
            post(vm_power),
        )
        .route(
            "/api2/json/nodes/{node}/{kind}/{vmid}/snapshot",
            get(list_snapshots).post(create_snapshot),
        )
        .route(
            "/api2/json/nodes/{node}/{kind}/{vmid}/snapshot/{snap}/rollback",
            post(rollback_snapshot),
        )
        .route(
            "/api2/json/nodes/{node}/{kind}/{vmid}/snapshot/{snap}",
            delete(delete_snapshot),
        )
        .with_state(state)
}

fn make_client(base_url: String, token_secret: &str) -> ProxmoxClient {
    ProxmoxClient::new(ProxmoxConfig {
        base_url,
        token_id: TOKEN_ID.to_owned(),
        token_secret: token_secret.to_owned(),
        ca_pem: None,
        strict_pq: false,
    })
    .expect("build proxmox client")
}

/// Risk: leaking `token_secret` through `Debug` exposes API credentials in logs and panics.
#[test]
fn config_and_client_debug_redact_token_secret() {
    let config = ProxmoxConfig {
        base_url: "https://192.0.2.20:8006".to_owned(),
        token_id: TOKEN_ID.to_owned(),
        token_secret: TOKEN_SECRET.to_owned(),
        ca_pem: Some("-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----".to_owned()),
        strict_pq: true,
    };
    let config_debug = format!("{config:?}");
    assert!(!config_debug.contains(TOKEN_SECRET));
    assert!(config_debug.contains("[REDACTED]"));

    let client = make_client("http://192.0.2.20:8006".to_owned(), TOKEN_SECRET);
    let client_debug = format!("{client:?}");
    assert!(!client_debug.contains(TOKEN_SECRET));
    assert!(client_debug.contains("[REDACTED]"));
}

/// Risk: unvalidated path segments allow path traversal or query injection against Proxmox routes.
#[tokio::test]
async fn rejects_traversal_slash_and_whitespace_segments() {
    let client = make_client("http://192.0.2.20:8006".to_owned(), TOKEN_SECRET);

    for bad_node in ["", "../etc", "pve01/extra", "pve 01", "pve01 "] {
        assert!(matches!(
            client.list_qemu_vms(bad_node).await,
            Err(ProxmoxError::InvalidSegment { field: "node", .. })
        ));
    }
    for bad_vmid in ["", "../100", "100/config", "100 ", "vm-100"] {
        assert!(matches!(
            client
                .list_snapshots("pve01", GuestKind::Qemu, bad_vmid)
                .await,
            Err(ProxmoxError::InvalidSegment { field: "vmid", .. })
        ));
    }
    for bad_snap in ["", "..", "pre/upgrade", "pre upgrade", "snap?force=1"] {
        assert!(matches!(
            client
                .delete_snapshot("pve01", GuestKind::Qemu, "100", bad_snap)
                .await,
            Err(ProxmoxError::InvalidSegment {
                field: "snapshot_name",
                ..
            })
        ));
    }
}

/// Risk: wrong auth header, envelope decoding, power route, or snapshot lifecycle breaks Proxmox control.
#[tokio::test]
async fn lists_guests_runs_power_and_manages_snapshots_over_loopback() {
    let state = MockState::new();
    let (base_url, handle) = spawn_server(mock_app(state.clone())).await;

    let bad_client = make_client(base_url.clone(), "wrong-secret");
    assert!(matches!(
        bad_client.list_nodes().await,
        Err(ProxmoxError::Unauthorized { status: 401, .. })
    ));

    let client = make_client(base_url, TOKEN_SECRET);

    let nodes = client.list_nodes().await.expect("list nodes");
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].node, "pve01");
    assert_eq!(nodes[0].status, "online");

    let qemu = client.list_qemu_vms("pve01").await.expect("list qemu");
    assert_eq!(qemu.len(), 1);
    assert_eq!(qemu[0].vmid, 100);
    assert_eq!(qemu[0].name.as_deref(), Some("web-01"));
    assert_eq!(qemu[0].template, Some(false));

    let lxc = client.list_lxc_containers("pve01").await.expect("list lxc");
    assert_eq!(lxc.len(), 1);
    assert_eq!(lxc[0].vmid, 200);
    assert_eq!(lxc[0].name.as_deref(), Some("dns-01"));

    let storage = client.list_storage("pve01").await.expect("list storage");
    assert_eq!(storage.len(), 1);
    assert_eq!(storage[0].storage, "local-zfs");
    assert_eq!(storage[0].storage_type.as_deref(), Some("zfspool"));
    assert_eq!(storage[0].active, Some(true));
    assert_eq!(storage[0].shared, Some(false));

    let power_upid = client
        .vm_power("pve01", GuestKind::Qemu, "100", PowerAction::Reboot)
        .await
        .expect("vm power");
    assert!(power_upid.starts_with("UPID:pve01:"));
    assert!(power_upid.contains("qemureboot:100"));

    let create_upid = client
        .create_snapshot(
            "pve01",
            GuestKind::Qemu,
            "100",
            "pre-patch",
            Some("before kernel update"),
        )
        .await
        .expect("create snapshot");
    assert!(create_upid.contains("qmsnapshot:100"));

    let snaps = client
        .list_snapshots("pve01", GuestKind::Qemu, "100")
        .await
        .expect("list snapshots");
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].name, "pre-patch");
    assert_eq!(
        snaps[0].description.as_deref(),
        Some("before kernel update")
    );

    let rollback_upid = client
        .rollback_snapshot("pve01", GuestKind::Qemu, "100", "pre-patch")
        .await
        .expect("rollback snapshot");
    assert!(rollback_upid.contains("qmrollback:100"));

    let delete_upid = client
        .delete_snapshot("pve01", GuestKind::Qemu, "100", "pre-patch")
        .await
        .expect("delete snapshot");
    assert!(delete_upid.contains("qmdelsnapshot:100"));

    let snaps_after = client
        .list_snapshots("pve01", GuestKind::Qemu, "100")
        .await
        .expect("list snapshots after delete");
    assert!(snaps_after.is_empty());

    let events = state.events.lock().expect("lock events").clone();
    assert!(events.contains(&"POST /nodes/pve01/qemu/100/status/reboot".to_owned()));
    assert!(events.contains(&"POST /nodes/pve01/qemu/100/snapshot:pre-patch".to_owned()));
    assert!(events.contains(&"POST /nodes/pve01/qemu/100/snapshot/pre-patch/rollback".to_owned()));
    assert!(events.contains(&"DELETE /nodes/pve01/qemu/100/snapshot/pre-patch".to_owned()));

    handle.abort();
}

/// Risk: unbounded response reading lets a misbehaving endpoint exhaust client memory.
#[tokio::test]
async fn rejects_responses_over_size_limit() {
    let app = Router::new().route("/api2/json/nodes", get(oversized_nodes));
    let (base_url, handle) = spawn_server(app).await;
    let client = make_client(base_url, TOKEN_SECRET);

    assert!(matches!(
        client.list_nodes().await,
        Err(ProxmoxError::ResponseTooLarge { .. })
    ));

    handle.abort();
}
