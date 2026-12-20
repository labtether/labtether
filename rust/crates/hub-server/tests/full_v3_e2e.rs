//! End-to-end strict post-quantum HTTPS (`X25519MLKEM768`) integration test covering
//! Hub inventory, alerts, fleet routes, admin routes, MCP JSON-RPC, and backup/restore.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use http::{Method, Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use labtether_client_core::{AlertAckResponse, ClientError, HubClient};
use labtether_hub_db::{HubSnapshot, HubStore, MemoryStore, PostgresStore, unix_now};
use labtether_hub_server::TestHub;
use labtether_pq_crypto::{
    is_post_quantum_kx, load_pem_certs, load_pem_private_key, pq_client_config,
    root_cert_store_from_pem,
};
use labtether_protocol::HeartbeatData;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::{NamedGroup, ProtocolVersion, RootCertStore};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const API_TOKEN: &str = "api-token-e2e";
const AGENT_TOKEN: &str = "agent-token-e2e";
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

struct TestPki {
    ca_pem: Vec<u8>,
    roots: RootCertStore,
    server_certs: Vec<CertificateDer<'static>>,
    server_key: PrivateKeyDer<'static>,
}

fn generate_test_pki() -> TestPki {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().expect("CA key"))
        .expect("self-signed CA");
    let key = KeyPair::generate().expect("server key");
    let params = CertificateParams::new(vec!["localhost".into(), "127.0.0.1".into()])
        .expect("server params");
    let cert = params.signed_by(&key, &ca).expect("leaf cert");
    let ca_pem = ca.pem().into_bytes();
    TestPki {
        roots: root_cert_store_from_pem(&ca_pem).expect("CA roots"),
        server_certs: load_pem_certs(cert.pem().as_bytes()).expect("leaf PEM"),
        server_key: load_pem_private_key(key.serialize_pem().as_bytes()).expect("key PEM"),
        ca_pem,
    }
}

struct PqHttp {
    addr: SocketAddr,
    connector: TlsConnector,
}

impl PqHttp {
    fn new(addr: SocketAddr, roots: RootCertStore) -> Self {
        let tls = pq_client_config(roots, true).expect("strict PQ client config");
        Self {
            addr,
            connector: TlsConnector::from(Arc::new(tls)),
        }
    }

    async fn send_raw(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&[u8]>,
    ) -> (StatusCode, Vec<u8>) {
        let tcp = TcpStream::connect(self.addr).await.expect("connect Hub");
        let name = ServerName::try_from("localhost").expect("server name");
        let tls = self.connector.connect(name, tcp).await.expect("PQ TLS");
        let (_, conn) = tls.get_ref();
        assert_eq!(conn.protocol_version(), Some(ProtocolVersion::TLSv1_3));
        let kx = conn.negotiated_key_exchange_group().expect("kx").name();
        assert_eq!(kx, NamedGroup::X25519MLKEM768);
        assert!(is_post_quantum_kx(kx));

        let (mut sender, h1) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .expect("HTTP/1.1 handshake");
        tokio::spawn(async move {
            let _ = h1.await;
        });

        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "localhost");
        if let Some(bearer) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        let payload = match body {
            Some(bytes) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(bytes.to_vec())
            }
            None => Body::empty(),
        };
        let resp = sender
            .send_request(req.body(payload).expect("req"))
            .await
            .expect("send");
        let status = resp.status();
        let raw = to_bytes(Body::new(resp.into_body()), MAX_BODY_BYTES)
            .await
            .expect("body");
        (status, raw.to_vec())
    }

    async fn json(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        payload: Option<&Value>,
    ) -> (StatusCode, Value) {
        let encoded = payload.map(|v| serde_json::to_vec(v).expect("encode JSON"));
        let (status, raw) = self.send_raw(method, path, token, encoded.as_deref()).await;
        let parsed = serde_json::from_slice(&raw)
            .unwrap_or_else(|e| panic!("invalid JSON from {path} ({status}): {e}"));
        (status, parsed)
    }

    async fn status(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        payload: Option<&Value>,
    ) -> StatusCode {
        let encoded = payload.map(|v| serde_json::to_vec(v).expect("encode JSON"));
        self.send_raw(method, path, token, encoded.as_deref())
            .await
            .0
    }

    async fn get_ok(&self, path: &str) -> Value {
        let (status, body) = self.json(Method::GET, path, Some(API_TOKEN), None).await;
        assert_eq!(status, StatusCode::OK, "GET {path}");
        body
    }

    async fn get_len(&self, path: &str) -> usize {
        self.get_ok(path)
            .await
            .as_array()
            .unwrap_or_else(|| panic!("GET {path} must return array"))
            .len()
    }

    async fn post_created(&self, path: &str, payload: Value) -> Value {
        let (status, body) = self
            .json(Method::POST, path, Some(API_TOKEN), Some(&payload))
            .await;
        assert_eq!(status, StatusCode::CREATED, "POST {path}");
        body
    }

    async fn mcp(&self, id: i64, method: &str, params: Value) -> Value {
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let (status, resp) = self
            .json(Method::POST, "/api/v2/mcp", Some(API_TOKEN), Some(&req))
            .await;
        assert_eq!(status, StatusCode::OK, "MCP {method}");
        assert!(resp.get("error").is_none(), "MCP error: {resp}");
        resp
    }
}

fn heartbeat(asset_id: &str, name: &str, status: &str) -> HeartbeatData {
    HeartbeatData {
        asset_id: asset_id.to_owned(),
        r#type: "server".to_owned(),
        name: name.to_owned(),
        source: "agent".to_owned(),
        status: status.to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        ..HeartbeatData::default()
    }
}

fn mcp_tool_json(resp: &Value) -> Value {
    assert_eq!(resp["result"]["isError"], false);
    let text = resp["result"]["content"][0]["text"].as_str().expect("text");
    serde_json::from_str(text).expect("tool JSON")
}

async fn assert_unauth_matrix(unauth: &HubClient, http: &PqHttp) {
    assert!(matches!(
        unauth.list_nodes().await,
        Err(ClientError::Unauthorized)
    ));
    assert!(matches!(
        unauth.whoami().await,
        Err(ClientError::Unauthorized)
    ));
    for path in [
        "/api/v2/groups",
        "/api/v2/topology",
        "/api/v2/services",
        "/api/v2/actions",
        "/api/v2/schedules",
        "/api/v2/webhooks",
        "/api/v2/backup/export",
        "/api/v2/whoami",
        "/api/v2/alerts/rules",
        "/api/v2/alerts/silences",
        "/api/v2/logs",
        "/api/v2/audit",
        "/api/v2/health/checks",
    ] {
        let st = http.status(Method::GET, path, None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "GET {path}");
    }
    let mcp = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let snap = json!({ "format_version": 1, "exported_unix": 0, "assets": [], "alerts": [] });
    let rule = json!({ "name": "blocked", "metric": "cpu", "threshold": 90 });
    for (path, body) in [
        ("/api/v2/groups", json!({ "name": "blocked" })),
        ("/api/v2/backup/restore", snap),
        ("/api/v2/alerts/rules", rule),
        ("/api/v2/mcp", mcp.clone()),
    ] {
        let st = http.status(Method::POST, path, None, Some(&body)).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "POST {path}");
    }
    for (method, path, body) in [
        (Method::GET, "/api/v2/groups", None),
        (Method::GET, "/api/v2/whoami", None),
        (Method::POST, "/api/v2/mcp", Some(&mcp)),
    ] {
        let st = http.status(method, path, Some("wrong"), body).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "bad token {path}");
    }
}

async fn verify_fleet_and_admin(client: &HubClient, http: &PqHttp) {
    let who = client.whoami().await.expect("whoami");
    assert_eq!(
        (who.role.as_str(), who.auth_type.as_str()),
        ("admin", "bearer_token")
    );
    assert_eq!(who.scopes, vec!["*"]);

    assert!(client.list_groups().await.expect("groups").is_empty());
    let grp = json!({ "name": "core", "asset_ids": ["node-pve01", "node-nas01"] });
    assert_eq!(
        http.post_created("/api/v2/groups", grp).await["asset_ids"],
        json!(["node-nas01", "node-pve01"])
    );
    assert_eq!(http.get_len("/api/v2/groups").await, 1);
    assert_eq!(
        http.get_ok("/api/v2/topology").await["nodes"],
        json!(["node-nas01", "node-pve01"])
    );
    assert_eq!(http.get_len("/api/v2/services").await, 0);

    assert!(client.list_actions().await.expect("actions").is_empty());
    let step =
        json!({ "name": "reload", "target": "node-pve01", "command": "systemctl reload caddy" });
    let act = http
        .post_created(
            "/api/v2/actions",
            json!({ "name": "Restart proxy", "steps": [step] }),
        )
        .await;
    let action_id = act["id"].as_str().expect("action id");
    assert_eq!(
        client.run_action(action_id).await.expect("run").action_id,
        action_id
    );
    assert!(http.get_ok("/api/v2/actions").await[0]["last_run_id"].is_string());

    let sched = json!({ "name": "Nightly", "cron_expr": "0 3 * * *", "action_id": action_id, "enabled": true });
    http.post_created("/api/v2/schedules", sched).await;
    assert_eq!(client.list_schedules().await.expect("schedules").len(), 1);

    assert!(client.list_webhooks().await.expect("webhooks").is_empty());
    let hook = json!({ "name": "Alerts", "url": "https://hooks.example.test/alerts", "events": ["alert.firing"], "secret": "s" });
    assert_eq!(
        http.post_created("/api/v2/webhooks", hook).await["has_secret"],
        true
    );
    assert_eq!(http.get_len("/api/v2/webhooks").await, 1);

    assert!(client.list_alert_rules().await.expect("rules").is_empty());
    let rule = json!({ "name": "High CPU", "metric": "cpu", "comparator": "gte", "threshold": 90.0, "severity": "warning" });
    http.post_created("/api/v2/alerts/rules", rule).await;
    assert_eq!(http.get_len("/api/v2/alerts/rules").await, 1);

    assert!(
        client
            .list_alert_silences()
            .await
            .expect("silences")
            .is_empty()
    );
    let sil =
        json!({ "matcher": "node-nas01", "reason": "maintenance", "ends_unix": unix_now() + 3600 });
    assert_eq!(
        http.post_created("/api/v2/alerts/silences", sil).await["matcher"],
        "node-nas01"
    );
    assert_eq!(
        client.list_alert_silences().await.expect("silences")[0]
            .reason
            .as_deref(),
        Some("maintenance")
    );

    let entry =
        json!({ "asset_id": "node-nas01", "level": "warning", "message": "disk queue high" });
    assert_eq!(
        http.post_created("/api/v2/logs", entry).await["level"],
        "warn"
    );
    assert_eq!(
        client
            .list_logs(Some("node-nas01"), Some("warn"), Some(10))
            .await
            .expect("logs")[0]
            .message,
        "disk queue high"
    );
    assert!(http.get_len("/api/v2/audit").await >= 2);
    assert_eq!(http.get_len("/api/v2/health/checks").await, 3);
}

async fn verify_mcp(http: &PqHttp) {
    let init = http.mcp(1, "initialize", json!({})).await;
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init["result"]["serverInfo"]["name"], "LabTether");
    let tools = http.mcp(2, "tools/list", json!(null)).await;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| t["name"].as_str().expect("name"))
        .collect();
    assert_eq!(
        names,
        vec![
            "list_nodes",
            "list_alerts",
            "acknowledge_alert",
            "export_snapshot_summary"
        ]
    );
    let nodes = mcp_tool_json(
        &http
            .mcp(3, "tools/call", json!({ "name": "list_nodes" }))
            .await,
    );
    assert_eq!(nodes.as_array().expect("nodes").len(), 2);
    let call = json!({ "name": "export_snapshot_summary" });
    let sum = mcp_tool_json(&http.mcp(4, "tools/call", call).await);
    assert_eq!(sum["asset_count"], 2);
    assert_eq!(sum["online_asset_count"], 1);
    assert_eq!(sum["alert_count"], 1);
    assert_eq!(sum["active_alert_count"], 1);
    assert_eq!(sum["acknowledged_alert_count"], 1);
}

async fn run_full_v3_round_trip<W, WF>(store: Arc<dyn HubStore>, wipe_store: W)
where
    W: FnOnce() -> WF,
    WF: Future<Output = ()>,
{
    let pki = generate_test_pki();
    let hub = TestHub::start_pq_tls_with_certs(
        store,
        API_TOKEN,
        AGENT_TOKEN,
        pki.server_certs,
        pki.server_key,
        true,
    )
    .await;
    let url = hub.base_url();
    let client = HubClient::with_ca_pem(&url, Some(API_TOKEN.into()), &pki.ca_pem, true)
        .expect("strict PQ HubClient");
    let http = PqHttp::new(hub.addr, pki.roots);

    assert_eq!(client.health().await.expect("healthz").status, "ok");
    let pve = heartbeat("node-pve01", "pve01", "online");
    assert!(
        client
            .post_heartbeat(AGENT_TOKEN, &pve)
            .await
            .expect("pve")
            .accepted
    );
    let nas = heartbeat("node-nas01", "nas01", "degraded");
    assert_eq!(
        client
            .post_heartbeat(AGENT_TOKEN, &nas)
            .await
            .expect("nas")
            .status,
        "degraded"
    );

    let nodes_before = client.list_nodes().await.expect("nodes");
    let alerts = client.list_alerts().await.expect("alerts");
    assert_eq!((nodes_before.len(), alerts.len()), (2, 1));
    assert!(alerts[0].active && !alerts[0].acknowledged);
    assert_eq!(
        client.ack_alert("node-nas01").await.expect("ack"),
        AlertAckResponse {
            asset_id: "node-nas01".into(),
            acknowledged: true,
        }
    );
    let alerts_before = client.list_alerts().await.expect("alerts after ack");
    assert!(alerts_before[0].acknowledged);

    verify_fleet_and_admin(&client, &http).await;
    verify_mcp(&http).await;

    let (est, backup) = http
        .send_raw(Method::GET, "/api/v2/backup/export", Some(API_TOKEN), None)
        .await;
    assert_eq!(est, StatusCode::OK);
    let snap = HubSnapshot::from_json_slice(&backup).expect("valid snapshot");
    assert_eq!((snap.assets.len(), snap.alerts.len()), (2, 1));

    wipe_store().await;
    assert!(client.list_nodes().await.expect("wiped nodes").is_empty());
    assert!(client.list_alerts().await.expect("wiped alerts").is_empty());

    let (rst, raw) = http
        .send_raw(
            Method::POST,
            "/api/v2/backup/restore",
            Some(API_TOKEN),
            Some(&backup),
        )
        .await;
    assert_eq!(rst, StatusCode::OK);
    let body: Value = serde_json::from_slice(&raw).expect("restore JSON");
    assert_eq!(
        (
            body["restored"].as_bool(),
            body["assets"].as_u64(),
            body["alerts"].as_u64()
        ),
        (Some(true), Some(2), Some(1))
    );
    assert_eq!(
        client.list_nodes().await.expect("restored nodes"),
        nodes_before
    );
    assert_eq!(
        client.list_alerts().await.expect("restored alerts"),
        alerts_before
    );

    let unauth = HubClient::with_ca_pem(&url, None, &pki.ca_pem, true).expect("unauth");
    assert_unauth_matrix(&unauth, &http).await;
    let bad = HubClient::with_ca_pem(&url, Some("wrong".into()), &pki.ca_pem, true).expect("bad");
    assert!(matches!(
        bad.list_nodes().await,
        Err(ClientError::Unauthorized)
    ));
}

/// Risk: mounted Hub API, fleet, admin, MCP, and snapshot backup/restore routes could fail
/// or lose auth checks over strict post-quantum (`X25519MLKEM768`) HTTPS.
#[tokio::test]
async fn strict_pq_https_full_v3_hub_fleet_admin_mcp_and_backup_round_trip() {
    let store = Arc::new(MemoryStore::new());
    let wipe = Arc::clone(&store);
    run_full_v3_round_trip(store, move || async move {
        wipe.clear().expect("clear memory store");
    })
    .await;
}

/// Risk: live PostgreSQL persistence could diverge from `MemoryStore` across strict PQ HTTPS
/// heartbeats, alerts, MCP queries, and snapshot export/wipe/restore.
#[tokio::test]
async fn strict_pq_https_full_v3_postgres_round_trip() {
    let Some(url) = std::env::var("LABTETHER_TEST_DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    else {
        eprintln!("skipping postgres e2e: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let store = Arc::new(
        PostgresStore::connect_and_migrate(&url)
            .await
            .expect("pg migrate"),
    );
    let empty = HubSnapshot::new(Vec::new(), Vec::new());
    store
        .restore_snapshot(empty.clone())
        .await
        .expect("pg wipe pre");
    let wipe = Arc::clone(&store);
    let cleanup = Arc::clone(&store);
    run_full_v3_round_trip(store, move || async move {
        wipe.restore_snapshot(empty).await.expect("pg wipe");
    })
    .await;
    cleanup
        .restore_snapshot(HubSnapshot::new(Vec::new(), Vec::new()))
        .await
        .expect("pg wipe post");
}
