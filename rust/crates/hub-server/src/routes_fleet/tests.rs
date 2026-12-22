//! Loopback HTTP integration tests for the fleet API sub-router.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use labtether_hub_db::{HubSnapshot, HubStore, MemoryStore, StoredAlert, StoredAsset, unix_now};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use super::{
    BackupRestoreResponse, FleetApiState, GroupRecord, MaintenanceWindowRecord, SavedActionRecord,
    ScheduleRecord, ServiceRecord, TopologyEdge, TopologySnapshot, UpdatePlanRecord, WebhookRecord,
    fleet_router,
};
use crate::audit_log::AuditLog;
use crate::devices::Devices;
use crate::topology_edges::TopologyEdges;

struct FleetTestServer {
    addr: SocketAddr,
    state: FleetApiState,
    shutdown: Option<oneshot::Sender<()>>,
}

impl FleetTestServer {
    async fn start(state: FleetApiState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback port");
        let addr = listener.local_addr().expect("local addr");
        let app = fleet_router(state.clone());
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        Self {
            addr,
            state,
            shutdown: Some(tx),
        }
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&[u8]>,
    ) -> (u16, Vec<u8>) {
        let addr = self.addr;
        let method = method.to_owned();
        let path = path.to_owned();
        let token = token.map(str::to_owned);
        let body = body.map(<[u8]>::to_vec);
        tokio::task::spawn_blocking(move || {
            raw_http_call(addr, &method, &path, token.as_deref(), body.as_deref())
        })
        .await
        .expect("join blocking http request")
    }
}

impl Drop for FleetTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

fn raw_http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&[u8]>,
) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");

    let payload = body.unwrap_or(&[]);
    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(bearer) = token {
        req.push_str(&format!("Authorization: Bearer {bearer}\r\n"));
    }
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .expect("write request head");
    if !payload.is_empty() {
        stream.write_all(payload).expect("write request body");
    }
    stream.flush().expect("flush request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("http header terminator");
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_ascii_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("parse http status");
    (status, raw[split + 4..].to_vec())
}

fn encode_json(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("encode json request")
}

/// Risk: any fleet endpoint lacking or bypassing bearer auth exposes mutations or Hub backups.
#[tokio::test]
async fn all_fleet_endpoints_require_valid_bearer_token() {
    let store = Arc::new(MemoryStore::new());
    let server = FleetTestServer::start(FleetApiState::with_store(store, "api-secret")).await;

    let endpoints = [
        ("GET", "/api/v2/groups"),
        ("POST", "/api/v2/groups"),
        ("POST", "/api/v2/groups/grp-1/maintenance"),
        ("GET", "/api/v2/topology"),
        ("POST", "/api/v2/topology/edges"),
        ("GET", "/api/v2/services"),
        ("POST", "/api/v2/services"),
        ("GET", "/api/v2/actions"),
        ("POST", "/api/v2/actions"),
        ("POST", "/api/v2/actions/act-1/run"),
        ("GET", "/api/v2/schedules"),
        ("POST", "/api/v2/schedules"),
        ("GET", "/api/v2/webhooks"),
        ("POST", "/api/v2/webhooks"),
        ("GET", "/api/v2/updates/plans"),
        ("POST", "/api/v2/updates/plans"),
        ("GET", "/api/v2/backup/export"),
        ("POST", "/api/v2/backup/restore"),
    ];

    for (method, path) in endpoints {
        let (missing, _) = server.send(method, path, None, Some(b"{not-json")).await;
        assert_eq!(
            missing,
            StatusCode::UNAUTHORIZED.as_u16(),
            "{method} {path}"
        );
        let (wrong, _) = server.send(method, path, Some("wrong"), None).await;
        assert_eq!(wrong, StatusCode::UNAUTHORIZED.as_u16(), "{method} {path}");
    }

    server.state.revoke_token("api-secret");
    let (revoked, _) = server
        .send("GET", "/api/v2/groups", Some("api-secret"), None)
        .await;
    assert_eq!(revoked, StatusCode::UNAUTHORIZED.as_u16());
}

/// Risk: invalid fleet CRUD inputs, self-loop edges, bad cron expressions, non-http(s) webhook
/// URLs, or maintenance windows failing to block actions corrupt state or allow unsafe runs.
#[tokio::test]
async fn fleet_crud_round_trips_and_validation() {
    let store = Arc::new(MemoryStore::new());
    for id in ["nas01", "app01", "pve01"] {
        store
            .upsert_asset(StoredAsset {
                asset_id: id.to_owned(),
                name: id.to_owned(),
                status: "online".to_owned(),
                platform: "linux".to_owned(),
                capabilities: vec!["files".to_owned()],
                last_seen_unix: 1_700_000_000,
                ..StoredAsset::default()
            })
            .await
            .expect("seed asset");
    }
    let devices = Devices::new(Arc::default(), Arc::clone(&store) as Arc<dyn HubStore>);
    let state = FleetApiState::with_store(store, "api-token").with_devices(
        devices,
        AuditLog::default(),
        TopologyEdges::default(),
    );
    let server = FleetTestServer::start(state).await;
    let tok = Some("api-token");

    // Groups + maintenance window.
    let bad_group = encode_json(&json!({"name": "   "}));
    let (status, _) = server
        .send("POST", "/api/v2/groups", tok, Some(&bad_group))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let group_req = encode_json(&json!({"name": "Storage", "asset_ids": ["nas01", "nas01"]}));
    let (status, body) = server
        .send("POST", "/api/v2/groups", tok, Some(&group_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let group: GroupRecord = serde_json::from_slice(&body).expect("decode group");
    assert_eq!(group.asset_ids, vec!["nas01"]);
    assert_eq!(group.slug, "storage");
    assert_eq!(group.node_count, 1);
    assert_eq!(group.updated_unix, group.created_unix);

    let now = unix_now();
    let bad_mw = encode_json(&json!({"name": "Patch", "start_unix": now + 100, "end_unix": now}));
    let (status, _) = server
        .send(
            "POST",
            &format!("/api/v2/groups/{}/maintenance", group.id),
            tok,
            Some(&bad_mw),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let (status, _) = server
        .send(
            "POST",
            "/api/v2/groups/missing/maintenance",
            tok,
            Some(&encode_json(&json!({
                "name": "Patch", "start_unix": now - 60, "end_unix": now + 60
            }))),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND.as_u16());

    let mw_req = encode_json(&json!({
        "name": "Scrub window",
        "start_unix": now - 60,
        "end_unix": now + 3600,
        "suppress_alerts": true,
        "block_actions": true,
        "block_updates": false
    }));
    let (status, body) = server
        .send(
            "POST",
            &format!("/api/v2/groups/{}/maintenance", group.id),
            tok,
            Some(&mw_req),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let mw: MaintenanceWindowRecord = serde_json::from_slice(&body).expect("decode mw");
    assert!(mw.block_actions);

    let (status, body) = server.send("GET", "/api/v2/groups", tok, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let groups: Vec<GroupRecord> = serde_json::from_slice(&body).expect("decode groups");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].maintenance_windows.len(), 1);
    assert!(groups[0].updated_unix >= group.created_unix);

    // Topology edges + nodes merged with HubStore assets.
    let self_edge = encode_json(&json!({
        "source_asset_id": "nas01", "target_asset_id": "nas01", "relationship_type": "connects_to"
    }));
    let (status, _) = server
        .send("POST", "/api/v2/topology/edges", tok, Some(&self_edge))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let edge_req = encode_json(&json!({
        "source_asset_id": "app01", "target_asset_id": "pve01", "relationship_type": "runs_on"
    }));
    let (status, body) = server
        .send("POST", "/api/v2/topology/edges", tok, Some(&edge_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let edge: TopologyEdge = serde_json::from_slice(&body).expect("decode edge");
    assert_eq!(edge.relationship_type, "hosted_on");

    let (status, _) = server
        .send("POST", "/api/v2/topology/edges", tok, Some(&edge_req))
        .await;
    assert_eq!(status, StatusCode::CONFLICT.as_u16());

    let (status, body) = server.send("GET", "/api/v2/topology", tok, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let topo: TopologySnapshot = serde_json::from_slice(&body).expect("decode topology");
    assert_eq!(topo.edges.len(), 1);
    assert_eq!(topo.nodes, vec!["app01", "nas01", "pve01"]);

    // Services.
    let bad_svc = encode_json(&json!({"asset_id": "app01", "name": "api", "port": 0}));
    let (status, _) = server
        .send("POST", "/api/v2/services", tok, Some(&bad_svc))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let svc_req = encode_json(
        &json!({"asset_id": "app01", "name": "caddy", "protocol": "https", "port": 443}),
    );
    let (status, body) = server
        .send("POST", "/api/v2/services", tok, Some(&svc_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let svc: ServiceRecord = serde_json::from_slice(&body).expect("decode service");
    assert_eq!(svc.state, "running");

    let (status, body) = server.send("GET", "/api/v2/services", tok, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let services: Vec<ServiceRecord> = serde_json::from_slice(&body).expect("decode services");
    assert_eq!(services, vec![svc]);

    // Actions: blocked under active maintenance window, refused while the device is away.
    let blocked_req = encode_json(&json!({
        "name": "Restart NFS",
        "steps": [{"name": "restart", "target": "nas01", "command": "systemctl restart nfs"}]
    }));
    let (status, body) = server
        .send("POST", "/api/v2/actions", tok, Some(&blocked_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let blocked_act: SavedActionRecord = serde_json::from_slice(&body).expect("decode action");

    let (status, _) = server
        .send(
            "POST",
            &format!("/api/v2/actions/{}/run", blocked_act.id),
            tok,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT.as_u16());

    let ok_req = encode_json(&json!({
        "name": "Check disk",
        "steps": [{"name": "df", "target": "app01", "command": "df -h"}]
    }));
    let (status, body) = server
        .send("POST", "/api/v2/actions", tok, Some(&ok_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let ok_act: SavedActionRecord = serde_json::from_slice(&body).expect("decode action");
    assert_eq!(ok_act.step_count, 1);
    assert_eq!(ok_act.targets, vec!["app01"]);
    assert_eq!(ok_act.created_by, "api-token");

    let (status, body) = server
        .send(
            "POST",
            &format!("/api/v2/actions/{}/run", ok_act.id),
            tok,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT.as_u16());
    let refusal = String::from_utf8_lossy(&body);
    assert!(refusal.contains("app01"), "{refusal}");

    let (status, _) = server
        .send("POST", "/api/v2/actions/missing/run", tok, None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND.as_u16());

    let (status, body) = server.send("GET", "/api/v2/actions", tok, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let actions: Vec<SavedActionRecord> = serde_json::from_slice(&body).expect("decode actions");
    assert_eq!(actions.len(), 2);

    // Schedules.
    let bad_sched = encode_json(&json!({
        "name": "Bad cron", "cron_expr": "99 * * * *", "command": "uptime", "targets": ["app01"]
    }));
    let (status, _) = server
        .send("POST", "/api/v2/schedules", tok, Some(&bad_sched))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let sched_req = encode_json(&json!({
        "name": "Nightly check", "cron_expr": "0 3 * * *", "command": "df -h", "targets": ["app01"]
    }));
    let (status, body) = server
        .send("POST", "/api/v2/schedules", tok, Some(&sched_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let sched: ScheduleRecord = serde_json::from_slice(&body).expect("decode schedule");
    let (status, body) = server.send("GET", "/api/v2/schedules", tok, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let schedules: Vec<ScheduleRecord> = serde_json::from_slice(&body).expect("decode schedules");
    assert_eq!(schedules, vec![sched]);

    // Webhooks: reject empty/non-http(s)/userinfo/fragment URLs and omit secrets from responses.
    for bad_url in [
        "",
        "   ",
        "ftp://hooks.example.com/hook",
        "file:///etc/passwd",
        "https://user:pass@hooks.example.com/hook",
        "https://hooks.example.com/hook#frag",
        "http://:8080/hook",
        "https://[::1/hook",
        "https://hooks.example.com:0/hook",
    ] {
        let req = encode_json(&json!({"name": "Bad", "url": bad_url}));
        let (status, _) = server
            .send("POST", "/api/v2/webhooks", tok, Some(&req))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST.as_u16(), "url={bad_url:?}");
    }

    let wh_req = encode_json(&json!({
        "name": "Alert hook",
        "url": "https://hooks.example.com/labtether",
        "events": ["alert.opened", "alert.resolved", "alert.opened"],
        "secret": "do-not-echo"
    }));
    let (status, body) = server
        .send("POST", "/api/v2/webhooks", tok, Some(&wh_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let body_text = String::from_utf8_lossy(&body);
    assert!(!body_text.contains("do-not-echo"));
    let wh: WebhookRecord = serde_json::from_slice(&body).expect("decode webhook");
    assert!(wh.has_secret);
    assert_eq!(wh.events, vec!["alert.opened", "alert.resolved"]);
    assert_eq!(wh.created_by, "api-token");

    let (status, body) = server.send("GET", "/api/v2/webhooks", tok, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let webhooks: Vec<WebhookRecord> = serde_json::from_slice(&body).expect("decode webhooks");
    assert_eq!(webhooks, vec![wh]);

    // Update plans.
    let bad_plan = encode_json(&json!({"name": "OS", "targets": [], "scopes": ["os"]}));
    let (status, _) = server
        .send("POST", "/api/v2/updates/plans", tok, Some(&bad_plan))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let plan_req = encode_json(&json!({
        "name": "Security patches", "targets": ["app01", "nas01"], "scopes": ["os", "containers"]
    }));
    let (status, body) = server
        .send("POST", "/api/v2/updates/plans", tok, Some(&plan_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let plan: UpdatePlanRecord = serde_json::from_slice(&body).expect("decode plan");
    assert_eq!(plan.status, "planned");
    assert_eq!(plan.scopes, vec!["containers", "os"]);

    let (status, body) = server.send("GET", "/api/v2/updates/plans", tok, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let plans: Vec<UpdatePlanRecord> = serde_json::from_slice(&body).expect("decode plans");
    assert_eq!(plans, vec![plan]);
}

/// Risk: backup export/restore failing to preserve live assets and alert acknowledgements, or
/// accepting a dangling snapshot that wipes live Hub state, breaks recovery.
#[tokio::test]
async fn backup_export_restore_round_trip_and_unavailable_without_store() {
    let no_store = FleetTestServer::start(FleetApiState::with_token("api-token")).await;
    let (status, _) = no_store
        .send("GET", "/api/v2/backup/export", Some("api-token"), None)
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE.as_u16());

    let store = Arc::new(MemoryStore::new());
    let nas = StoredAsset {
        asset_id: "node-01".to_owned(),
        name: "nas01".to_owned(),
        status: "degraded".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["files".to_owned()],
        last_seen_unix: 1_700_000_000,
        ..StoredAsset::default()
    };
    store.upsert_asset(nas.clone()).await.expect("upsert asset");
    store
        .upsert_alert(StoredAlert {
            asset_id: "node-01".to_owned(),
            asset_name: "nas01".to_owned(),
            summary: "nas01 reported status degraded".to_owned(),
            active: true,
            acknowledged: false,
            updated_unix: 1_700_000_010,
            ..StoredAlert::default()
        })
        .await
        .expect("upsert alert");
    let acked = store.acknowledge_alert("node-01").await.expect("ack alert");

    let server =
        FleetTestServer::start(FleetApiState::with_store(store.clone(), "api-token")).await;
    let tok = Some("api-token");

    let (status, exported_bytes) = server.send("GET", "/api/v2/backup/export", tok, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let exported: HubSnapshot = serde_json::from_slice(&exported_bytes).expect("decode snapshot");
    assert_eq!(exported.assets, vec![nas.clone()]);
    assert_eq!(exported.alerts, vec![acked.clone()]);

    // Invalid restore must return 400 without wiping live store.
    let dangling = HubSnapshot::new(
        Vec::new(),
        vec![StoredAlert {
            asset_id: "missing-node".to_owned(),
            asset_name: "ghost".to_owned(),
            summary: "ghost reported status offline".to_owned(),
            active: true,
            acknowledged: false,
            updated_unix: 1_700_000_020,
            ..StoredAlert::default()
        }],
    );
    let dangling_bytes = dangling.to_json_vec().expect("encode dangling");
    let (status, _) = server
        .send("POST", "/api/v2/backup/restore", tok, Some(&dangling_bytes))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());
    assert_eq!(store.list_assets().await.unwrap(), vec![nas.clone()]);

    // Wipe and restore exported snapshot over HTTP.
    store.clear().expect("clear store");
    assert!(store.list_assets().await.unwrap().is_empty());

    let (status, restore_bytes) = server
        .send("POST", "/api/v2/backup/restore", tok, Some(&exported_bytes))
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let restored: BackupRestoreResponse =
        serde_json::from_slice(&restore_bytes).expect("decode restore response");
    assert_eq!(
        restored,
        BackupRestoreResponse {
            restored: true,
            assets: 1,
            alerts: 1,
            restart_required: false,
        }
    );
    assert_eq!(store.list_assets().await.unwrap(), vec![nas]);
    assert_eq!(store.list_alerts().await.unwrap(), vec![acked]);
}
