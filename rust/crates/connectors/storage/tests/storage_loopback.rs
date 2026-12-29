//! Loopback HTTP integration tests for TrueNAS, PBS, and Unraid storage connectors.

#[path = "suite/unraid_loopback.rs"]
mod unraid_loopback;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use labtether_connector_storage::{PbsClient, StorageError, TrueNasClient, TrueNasShareKind};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const TRUENAS_KEY: &str = "tn-test-key-01";
const PBS_TOKEN_ID: &str = "reader@pbs!monitor";
const PBS_TOKEN_SECRET: &str = "pbs-test-secret-01";

#[derive(Clone, Default)]
struct TrueNasState {
    scrub_calls: Arc<Mutex<Vec<(u64, String)>>>,
}

#[derive(Clone, Default)]
struct PbsState {
    requests: Arc<AtomicUsize>,
}

async fn spawn_server(app: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback port");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

fn has_auth(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        == Some(expected)
}

fn truenas_router(state: TrueNasState) -> Router {
    Router::new()
        .route("/api/v2.0/system/info", get(tn_system_info))
        .route("/api/v2.0/pool", get(tn_pools))
        .route("/api/v2.0/pool/dataset", get(tn_datasets))
        .route("/api/v2.0/zfs/snapshot", get(tn_snapshots))
        .route("/api/v2.0/sharing/smb", get(tn_smb_shares))
        .route("/api/v2.0/sharing/nfs", get(tn_nfs_shares))
        .route("/api/v2.0/alert/list", get(tn_alerts))
        .route("/api/v2.0/pool/id/{id}/scrub", post(tn_start_scrub))
        .with_state(state)
}

fn check_tn_auth(headers: &HeaderMap) -> Result<(), StatusCode> {
    let expected = format!("Bearer {TRUENAS_KEY}");
    if has_auth(headers, &expected) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn tn_system_info(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    check_tn_auth(&headers)?;
    Ok(Json(json!({
        "hostname": "nas01",
        "version": "TrueNAS-SCALE-24.10",
        "model": "Xeon-E",
        "cores": 8,
        "physmem": 68719476736_u64,
        "uptime": "12 days",
        "uptime_seconds": 1036800.0,
        "loadavg": [0.42, 0.35, 0.28],
        "ecc_memory": true
    })))
}

async fn tn_pools(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    check_tn_auth(&headers)?;
    Ok(Json(json!([{
        "id": 1,
        "name": "tank",
        "status": "ONLINE",
        "healthy": true,
        "size": 16000000000000_u64,
        "allocated": 4000000000000_u64,
        "free": 12000000000000_u64,
        "fragmentation": "11%",
        "scan": {
            "function": "SCRUB",
            "state": "FINISHED",
            "errors": 0,
            "percentage": 100.0
        }
    }])))
}

async fn tn_datasets(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    check_tn_auth(&headers)?;
    Ok(Json(json!([
        {
            "id": "tank",
            "name": "tank",
            "pool": "tank",
            "type": "FILESYSTEM",
            "mountpoint": "/mnt/tank",
            "used": 4000000000000_u64,
            "available": 12000000000000_u64,
            "readonly": false,
            "compression": "lz4"
        },
        {
            "id": "tank/backups",
            "name": "tank/backups",
            "pool": "tank",
            "type": "FILESYSTEM",
            "mountpoint": {"value": "/mnt/tank/backups", "rawvalue": "/mnt/tank/backups"},
            "used": {"value": "1.00 TiB", "rawvalue": "1099511627776", "parsed": 1099511627776_u64},
            "available": {"value": "10.00 TiB", "rawvalue": "10995116277760"},
            "readonly": {"value": "off", "parsed": false},
            "compression": {"value": "zstd"}
        }
    ])))
}

async fn tn_snapshots(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    check_tn_auth(&headers)?;
    Ok(Json(json!([{
        "id": "tank/backups@auto-2026-12-01",
        "name": "tank/backups@auto-2026-12-01",
        "dataset": "tank/backups",
        "snapshot_name": "auto-2026-12-01",
        "pool": "tank",
        "used": 1048576_u64,
        "referenced": 1099511627776_u64
    }])))
}

async fn tn_smb_shares(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    check_tn_auth(&headers)?;
    Ok(Json(json!([{
        "id": 7,
        "name": "backups",
        "path": "/mnt/tank/backups",
        "enabled": true,
        "comment": "Backup share"
    }])))
}

async fn tn_nfs_shares(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    check_tn_auth(&headers)?;
    Ok(Json(json!([{
        "id": 9,
        "path": "/mnt/tank/media",
        "enabled": true,
        "comment": "Media export"
    }])))
}

async fn tn_alerts(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    check_tn_auth(&headers)?;
    Ok(Json(json!([{
        "uuid": "alert-01",
        "level": "WARNING",
        "source": "Smart",
        "klass": "SmartFailure",
        "formatted": "Pool tank scrub overdue",
        "dismissed": false,
        "node": "nas01"
    }])))
}

async fn tn_start_scrub(
    State(state): State<TrueNasState>,
    Path(pool_id): Path<u64>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    check_tn_auth(&headers)?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or(StatusCode::BAD_REQUEST)?;
    state
        .scrub_calls
        .lock()
        .expect("lock scrub calls")
        .push((pool_id, action.to_owned()));
    Ok(Json(json!(42)))
}

fn pbs_router(state: PbsState) -> Router {
    Router::new()
        .route("/api2/json/admin/datastore", get(pbs_datastores))
        .route(
            "/api2/json/admin/datastore/{store}/status",
            get(pbs_datastore_status),
        )
        .route(
            "/api2/json/admin/datastore/{store}/groups",
            get(pbs_backup_groups),
        )
        .route("/api2/json/nodes/localhost/tasks", get(pbs_tasks))
        .with_state(state)
}

fn check_pbs_auth(state: &PbsState, headers: &HeaderMap) -> Result<(), StatusCode> {
    state.requests.fetch_add(1, Ordering::SeqCst);
    let expected = format!("PBSAPIToken={PBS_TOKEN_ID}:{PBS_TOKEN_SECRET}");
    if has_auth(headers, &expected) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn pbs_datastores(
    State(state): State<PbsState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    check_pbs_auth(&state, &headers)?;
    Ok(Json(json!({
        "data": [{
            "store": "backup-main",
            "comment": "Primary datastore",
            "mount-status": "mounted"
        }]
    })))
}

async fn pbs_datastore_status(
    State(state): State<PbsState>,
    Path(store): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    check_pbs_auth(&state, &headers)?;
    if store != "backup-main" {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(json!({
        "data": {
            "total": 10000,
            "used": 2500,
            "avail": 7500,
            "mount-status": "mounted",
            "gc-status": {
                "upid": "UPID:pbs01:GC:1",
                "removed-bytes": 128
            }
        }
    })))
}

async fn pbs_backup_groups(
    State(state): State<PbsState>,
    Path(store): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    check_pbs_auth(&state, &headers)?;
    if store != "backup-main" {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(json!({
        "data": [{
            "backup-type": "vm",
            "backup-id": "100",
            "backup-count": 4,
            "last-backup": 1765000000
        }]
    })))
}

async fn pbs_tasks(
    State(state): State<PbsState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    check_pbs_auth(&state, &headers)?;
    Ok(Json(json!({
        "data": [{
            "upid": "UPID:pbs01:verify:1",
            "node": "pbs01",
            "worker_type": "verify",
            "status": "OK"
        }]
    })))
}

/// Risk: TrueNAS REST route paths, Bearer auth, wrapped dataset property decoding,
/// SMB/NFS share merging, or scrub job dispatch could drift from the API contract.
#[tokio::test]
async fn truenas_round_trip_and_scrub() {
    let state = TrueNasState::default();
    let (base_url, handle) = spawn_server(truenas_router(state.clone())).await;
    let client = TrueNasClient::new(&format!("{base_url}/api/v2.0"), TRUENAS_KEY).expect("client");

    let info = client.system_info().await.expect("system info");
    assert_eq!(info.hostname, "nas01");
    assert_eq!(info.version, "TrueNAS-SCALE-24.10");

    let pools = client.list_pools().await.expect("pools");
    assert_eq!(pools.len(), 1);
    assert_eq!(pools[0].name, "tank");
    assert!(pools[0].healthy);
    assert_eq!(pools[0].fragmentation.as_deref(), Some("11%"));

    let datasets = client.list_datasets().await.expect("datasets");
    assert_eq!(datasets.len(), 2);
    assert_eq!(datasets[1].mountpoint.as_deref(), Some("/mnt/tank/backups"));
    assert_eq!(datasets[1].used, Some(1_099_511_627_776));
    assert_eq!(datasets[1].compression.as_deref(), Some("zstd"));

    let snapshots = client.list_snapshots().await.expect("snapshots");
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].name, "tank/backups@auto-2026-12-01");

    let shares = client.list_shares().await.expect("shares");
    assert_eq!(shares.len(), 2);
    assert_eq!(shares[0].kind, TrueNasShareKind::Smb);
    assert_eq!(shares[0].name, "backups");
    assert_eq!(shares[1].kind, TrueNasShareKind::Nfs);
    assert_eq!(shares[1].name, "/mnt/tank/media");

    let alerts = client.list_alerts().await.expect("alerts");
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].level, "WARNING");

    let job_id = client.start_scrub(pools[0].id).await.expect("start scrub");
    assert_eq!(job_id, 42);
    let calls = state.scrub_calls.lock().expect("lock scrub calls");
    assert_eq!(calls.as_slice(), &[(1, "START".to_owned())]);

    handle.abort();
}

/// Risk: wrong Bearer credentials or invalid pool IDs must fail cleanly without
/// issuing a destructive scrub request.
#[tokio::test]
async fn truenas_rejects_bad_auth_and_zero_pool_id() {
    let state = TrueNasState::default();
    let (base_url, handle) = spawn_server(truenas_router(state.clone())).await;
    let client = TrueNasClient::new(&base_url, "wrong-key").expect("client");

    assert!(matches!(
        client.list_pools().await,
        Err(StorageError::Unauthorized)
    ));
    assert!(matches!(
        client.start_scrub(0).await,
        Err(StorageError::InvalidInput(_))
    ));
    assert!(
        state
            .scrub_calls
            .lock()
            .expect("lock scrub calls")
            .is_empty()
    );

    handle.abort();
}

/// Risk: PBS `PBSAPIToken=<id>:<secret>` auth, envelope decoding, or datastore
/// status/group/task endpoints could drift from the PBS HTTP API contract.
#[tokio::test]
async fn pbs_round_trip_datastores_groups_and_tasks() {
    let state = PbsState::default();
    let (base_url, handle) = spawn_server(pbs_router(state)).await;
    let client = PbsClient::new(
        &format!("{base_url}/api2/json"),
        PBS_TOKEN_ID,
        PBS_TOKEN_SECRET,
    )
    .expect("client");

    let stores = client.list_datastores().await.expect("datastores");
    assert_eq!(stores.len(), 1);
    assert_eq!(stores[0].store, "backup-main");

    let status = client
        .datastore_status("backup-main")
        .await
        .expect("datastore status");
    assert_eq!(status.store, "backup-main");
    assert_eq!(status.used, Some(2500));
    assert_eq!(
        status.gc_status.as_ref().and_then(|gc| gc.removed_bytes),
        Some(128)
    );

    let groups = client
        .list_backup_groups("backup-main")
        .await
        .expect("backup groups");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].backup_type, "vm");
    assert_eq!(groups[0].backup_id, "100");

    let tasks = client.list_tasks().await.expect("tasks");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].upid, "UPID:pbs01:verify:1");

    handle.abort();
}

/// Risk: bad PBS tokens must surface as unauthorized, and path-traversal store
/// names must be blocked locally before any HTTP request leaves the client.
#[tokio::test]
async fn pbs_rejects_bad_auth_and_path_traversal() {
    let state = PbsState::default();
    let (base_url, handle) = spawn_server(pbs_router(state.clone())).await;
    let client = PbsClient::new(&base_url, PBS_TOKEN_ID, "wrong-secret").expect("client");

    for bad_store in [
        "",
        "..",
        "../secret",
        "backup/nested",
        "backup\\nested",
        "a..b",
    ] {
        assert!(matches!(
            client.datastore_status(bad_store).await,
            Err(StorageError::InvalidInput(_))
        ));
        assert!(matches!(
            client.list_backup_groups(bad_store).await,
            Err(StorageError::InvalidInput(_))
        ));
    }
    assert_eq!(state.requests.load(Ordering::SeqCst), 0);

    assert!(matches!(
        client.list_datastores().await,
        Err(StorageError::Unauthorized)
    ));
    assert_eq!(state.requests.load(Ordering::SeqCst), 1);

    handle.abort();
}
