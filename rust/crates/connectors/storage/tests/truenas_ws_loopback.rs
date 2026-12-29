//! Loopback integration tests for TrueNAS JSON-RPC 2.0 WebSocket (`/api/current`)
//! and automatic REST API v2.0 fallback.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use labtether_connector_storage::{StorageError, TrueNasClient, TrueNasShareKind};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

const BARE_KEY: &str = "1-truenas-ws-key";
const USER_KEY: &str = "truenas_admin:1-truenas-ws-key";

#[derive(Clone, Default)]
struct MockWsState {
    expected_user: Option<String>,
    expected_key: String,
    use_zpool_scrub_run: bool,
    send_notification_before_reply: bool,
    connections: Arc<AtomicUsize>,
    methods_called: Arc<Mutex<Vec<String>>>,
    scrub_calls: Arc<Mutex<Vec<(String, String, String)>>>,
}

async fn spawn_ws_server(state: MockWsState) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let st = state.clone();
            tokio::spawn(async move {
                let accept = tokio_tungstenite::accept_hdr_async(
                    stream,
                    |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                        if req.uri().path() != "/api/current" {
                            let mut err = ErrorResponse::new(Some("not found".to_owned()));
                            *err.status_mut() = http::StatusCode::NOT_FOUND;
                            return Err(err);
                        }
                        Ok(resp)
                    },
                )
                .await;
                let Ok(mut ws) = accept else {
                    return;
                };
                st.connections.fetch_add(1, Ordering::SeqCst);
                let mut authed = false;

                while let Some(Ok(msg)) = ws.next().await {
                    let Message::Text(text) = msg else {
                        if matches!(msg, Message::Close(_)) {
                            break;
                        }
                        continue;
                    };
                    let req: Value = serde_json::from_str(&text).expect("valid json-rpc request");
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    let method = req
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let params = req.get("params").cloned().unwrap_or_else(|| json!([]));
                    st.methods_called
                        .lock()
                        .expect("lock methods")
                        .push(method.clone());

                    if st.send_notification_before_reply && authed {
                        let note = json!({
                            "jsonrpc": "2.0",
                            "method": "collection_update",
                            "params": { "msg": "changed" }
                        });
                        let _ = ws.send(Message::Text(note.to_string().into())).await;
                    }

                    let reply = handle_rpc(&st, &mut authed, id, &method, &params);
                    if ws
                        .send(Message::Text(reply.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    });
    (format!("http://{addr}"), handle)
}

fn handle_rpc(
    st: &MockWsState,
    authed: &mut bool,
    id: Value,
    method: &str,
    params: &Value,
) -> Value {
    match method {
        "auth.login_with_api_key" => {
            let key = params
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .unwrap_or_default();
            let ok = st.expected_user.is_none() && key == st.expected_key;
            *authed = ok;
            json!({ "jsonrpc": "2.0", "id": id, "result": ok })
        }
        "auth.login_ex" => {
            let obj = params.as_array().and_then(|arr| arr.first());
            let mech = obj.and_then(|v| v.get("mechanism")).and_then(Value::as_str);
            let user = obj.and_then(|v| v.get("username")).and_then(Value::as_str);
            let key = obj.and_then(|v| v.get("api_key")).and_then(Value::as_str);
            let ok = mech == Some("API_KEY_PLAIN")
                && user == st.expected_user.as_deref()
                && key == Some(st.expected_key.as_str());
            *authed = ok;
            let response_type = if ok { "SUCCESS" } else { "AUTH_ERR" };
            json!({ "jsonrpc": "2.0", "id": id, "result": { "response_type": response_type } })
        }
        _ if !*authed => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32001, "message": "Not authenticated" }
        }),
        "system.info" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "hostname": "nas25",
                "version": "TrueNAS-SCALE-25.10.0",
                "cores": 12,
                "physmem": 68719476736_u64,
                "uptime_seconds": 86400.0
            }
        }),
        "pool.query" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": [{
                "id": 7,
                "name": "tank",
                "status": "ONLINE",
                "healthy": true,
                "size": 16000000000000_u64,
                "allocated": 4000000000000_u64,
                "free": 12000000000000_u64
            }]
        }),
        "pool.dataset.query" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": [{
                "id": "tank/media",
                "name": "tank/media",
                "pool": "tank",
                "type": "FILESYSTEM",
                "used": { "parsed": 2048_u64 },
                "available": { "parsed": 4096_u64 }
            }]
        }),
        "zfs.snapshot.query" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": [{
                "id": "tank/media@daily-1",
                "name": "tank/media@daily-1",
                "dataset": "tank/media",
                "snapshot_name": "daily-1"
            }]
        }),
        "sharing.smb.query" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": [{
                "id": 1,
                "name": "media",
                "path": "/mnt/tank/media",
                "enabled": true,
                "comment": "Media share"
            }]
        }),
        "sharing.nfs.query" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": [{
                "id": 2,
                "path": "/mnt/tank/backups",
                "enabled": true
            }]
        }),
        "alert.list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": [{
                "uuid": "alert-25",
                "level": "WARNING",
                "formatted": "Pool tank scrub overdue",
                "dismissed": false
            }]
        }),
        "pool.scrub.scrub" if st.use_zpool_scrub_run => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": "Method pool.scrub.scrub does not exist" }
        }),
        "pool.scrub.scrub" | "zpool.scrub.run" => {
            let arr = params.as_array().expect("scrub params");
            let pool = arr[0].as_str().unwrap_or_default().to_owned();
            let action = arr[1].as_str().unwrap_or_default().to_owned();
            st.scrub_calls
                .lock()
                .expect("lock scrub")
                .push((method.to_owned(), pool, action));
            let job_id = if method == "zpool.scrub.run" {
                99_u64
            } else {
                42_u64
            };
            json!({ "jsonrpc": "2.0", "id": id, "result": job_id })
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Unknown method {other}") }
        }),
    }
}

/// Risk: TrueNAS 25.10+ removed REST API v2.0; if JSON-RPC 2.0 over `/api/current`
/// fails to authenticate, skip unsolicited notifications, or resolve pool ID -> name
/// for scrubs, modern TrueNAS servers cannot be managed.
#[tokio::test]
async fn truenas_jsonrpc_ws_round_trip_with_bare_key_and_notifications() {
    let state = MockWsState {
        expected_user: None,
        expected_key: BARE_KEY.to_owned(),
        use_zpool_scrub_run: false,
        send_notification_before_reply: true,
        ..Default::default()
    };
    let (base_url, handle) = spawn_ws_server(state.clone()).await;
    let client = TrueNasClient::new(&base_url, BARE_KEY).expect("client");

    let info = client.system_info().await.expect("system_info");
    assert_eq!(info.hostname, "nas25");
    assert_eq!(info.version, "TrueNAS-SCALE-25.10.0");

    let pools = client.list_pools().await.expect("list_pools");
    assert_eq!(pools.len(), 1);
    assert_eq!(pools[0].id, 7);
    assert_eq!(pools[0].name, "tank");

    let datasets = client.list_datasets().await.expect("list_datasets");
    assert_eq!(datasets.len(), 1);
    assert_eq!(datasets[0].used, Some(2048));

    let snapshots = client.list_snapshots().await.expect("list_snapshots");
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].snapshot_name.as_deref(), Some("daily-1"));

    let before_shares = state.connections.load(Ordering::SeqCst);
    let shares = client.list_shares().await.expect("list_shares");
    assert_eq!(shares.len(), 2);
    assert_eq!(shares[0].kind, TrueNasShareKind::Smb);
    assert_eq!(shares[1].kind, TrueNasShareKind::Nfs);
    assert_eq!(
        state.connections.load(Ordering::SeqCst) - before_shares,
        1,
        "list_shares should fetch SMB and NFS on one authenticated WebSocket session"
    );

    let alerts = client.list_alerts().await.expect("list_alerts");
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].uuid, "alert-25");

    let job_id = client.start_scrub(7).await.expect("start_scrub");
    assert_eq!(job_id, 42);
    assert_eq!(
        *state.scrub_calls.lock().expect("lock scrub"),
        vec![(
            "pool.scrub.scrub".to_owned(),
            "tank".to_owned(),
            "START".to_owned()
        )]
    );

    let missing = client.start_scrub(999).await;
    assert!(matches!(missing, Err(StorageError::InvalidInput(_))));

    handle.abort();
}

/// Risk: TrueNAS 25.10+/26.04+ requires `auth.login_ex` (`API_KEY_PLAIN`) for user-scoped
/// keys and migrates scrubs from `pool.scrub.scrub` to `zpool.scrub.run`.
#[tokio::test]
async fn truenas_jsonrpc_ws_supports_login_ex_and_zpool_scrub_run_fallback() {
    let state = MockWsState {
        expected_user: Some("truenas_admin".to_owned()),
        expected_key: BARE_KEY.to_owned(),
        use_zpool_scrub_run: true,
        ..Default::default()
    };
    let (base_url, handle) = spawn_ws_server(state.clone()).await;
    let client = TrueNasClient::new(&format!("{base_url}/api/current"), USER_KEY).expect("client");

    let info = client.system_info().await.expect("system_info");
    assert_eq!(info.hostname, "nas25");

    let job_id = client.start_scrub(7).await.expect("start_scrub");
    assert_eq!(job_id, 99);
    assert_eq!(
        *state.scrub_calls.lock().expect("lock scrub"),
        vec![(
            "zpool.scrub.run".to_owned(),
            "tank".to_owned(),
            "START".to_owned()
        )]
    );

    let wrong = TrueNasClient::new(&base_url, "truenas_admin:wrong-key").expect("wrong client");
    assert!(matches!(
        wrong.system_info().await,
        Err(StorageError::Unauthorized)
    ));

    handle.abort();
}

/// Risk: falling back to REST v2.0 on every call when `/api/current` is absent wastes
/// a WebSocket handshake per poll; caching the REST decision keeps older TrueNAS fast.
#[tokio::test]
async fn rest_only_truenas_probes_websocket_once_then_uses_rest() {
    let ws_probes = Arc::new(AtomicUsize::new(0));
    let probes = Arc::clone(&ws_probes);
    let app = axum::Router::new()
        .route(
            "/api/current",
            axum::routing::get(move || {
                let probes = Arc::clone(&probes);
                async move {
                    probes.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NOT_FOUND
                }
            }),
        )
        .route(
            "/api/v2.0/system/info",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "hostname": "legacy-nas",
                    "version": "TrueNAS-CORE-13.0"
                }))
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = TrueNasClient::new(&format!("http://{addr}"), BARE_KEY).expect("client");
    assert_eq!(
        client.system_info().await.expect("first").hostname,
        "legacy-nas"
    );
    assert_eq!(
        client.system_info().await.expect("second").hostname,
        "legacy-nas"
    );
    assert_eq!(ws_probes.load(Ordering::SeqCst), 1);

    handle.abort();
}
