//! Loopback HTTP integration tests for the `/api/v2` compatibility sub-router.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use labtether_client_core::endpoints::{
    ContainerSummary, HealthCheckSummary, ServiceSummary, TopologyEdgeSummary,
};
use labtether_client_core::{ClientError, HubClient};
use labtether_hub_core::TokenRegistry;
use labtether_hub_db::MemoryStore;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use super::{
    AT_REST_CIPHER, PQ_KEY_EXCHANGE_GROUP, SecurityPostureResponse, V2CompatState, v2_compat_router,
};

const API_TOKEN: &str = "compat-test-token";
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

struct CompatTestServer {
    addr: SocketAddr,
    state: V2CompatState,
    shutdown: Option<oneshot::Sender<()>>,
}

impl CompatTestServer {
    async fn start(state: V2CompatState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let app = v2_compat_router(state.clone());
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

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    async fn send_raw(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&[u8]>,
    ) -> (StatusCode, Vec<u8>) {
        let tcp = TcpStream::connect(self.addr).await.expect("connect");
        let (mut sender, h1) = hyper::client::conn::http1::handshake(TokioIo::new(tcp))
            .await
            .expect("http1 handshake");
        tokio::spawn(async move {
            let _ = h1.await;
        });
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1");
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
            .send_request(req.body(payload).expect("request"))
            .await
            .expect("send");
        let status = resp.status();
        let raw = to_bytes(Body::new(resp.into_body()), MAX_BODY_BYTES)
            .await
            .expect("read body");
        (status, raw.to_vec())
    }

    async fn send_json(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        payload: Option<&Value>,
    ) -> (StatusCode, Value) {
        let encoded = payload.map(|val| serde_json::to_vec(val).expect("encode json"));
        let (status, raw) = self.send_raw(method, path, token, encoded.as_deref()).await;
        let parsed = serde_json::from_slice(&raw)
            .unwrap_or_else(|err| panic!("invalid JSON from {path} ({status}): {err}"));
        (status, parsed)
    }

    async fn post_created(&self, path: &str, payload: &Value) -> Value {
        let (status, body) = self
            .send_json(Method::POST, path, Some(API_TOKEN), Some(payload))
            .await;
        assert_eq!(status, StatusCode::CREATED, "POST {path}: {body}");
        body
    }
}

impl Drop for CompatTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

/// Risk: wire-format drift on `/api/v2/edges`, `/api/v2/web-services`, `/api/v2/audit/events`,
/// or `/api/v2/synthetic-checks` breaks `HubClient` decoding in CLI, mobile, and desktop.
#[tokio::test]
async fn hub_client_decodes_all_compat_endpoints_and_audit_limits() {
    let state = V2CompatState::with_tls_posture(API_TOKEN, true, true);
    let server = CompatTestServer::start(state).await;
    let client = HubClient::new(&server.base_url(), Some(API_TOKEN.to_owned())).expect("client");

    let edge_v1 = json!({"id": "edge-1", "source_asset_id": "node-01", "target_asset_id": "node-02", "relationship_type": "hosts", "criticality": "high", "origin": "manual"});
    let edge_v2 = json!({"id": "edge-1", "source_asset_id": "node-01", "target_asset_id": "node-02", "relationship_type": "depends_on", "criticality": "critical", "origin": "discovery"});
    server.post_created("/api/v2/edges", &edge_v1).await;
    server.post_created("/api/v2/edges", &edge_v2).await;
    assert_eq!(
        client.list_topology_edges().await.expect("list edges"),
        vec![TopologyEdgeSummary {
            id: "edge-1".into(),
            source_asset_id: "node-01".into(),
            target_asset_id: "node-02".into(),
            relationship_type: "depends_on".into(),
            criticality: "critical".into(),
            origin: "discovery".into(),
        }]
    );

    let svc = json!({"id": "", "name": "Proxy", "category": "Network", "status": "online", "host_asset_id": "node-01", "url": "https://proxy.example.test"});
    let created = server.post_created("/api/v2/web-services", &svc).await;
    let svc_id = created["id"].as_str().expect("generated id");
    assert_eq!(
        client.list_services().await.expect("list services"),
        vec![ServiceSummary {
            id: svc_id.into(),
            name: "Proxy".into(),
            category: "Network".into(),
            status: "online".into(),
            host_asset_id: "node-01".into(),
            url: Some("https://proxy.example.test".into()),
        }]
    );

    for idx in 1..=12_i64 {
        let ev = json!({"id": format!("aud-{idx}"), "type": "action.run", "actor_id": "demo-user", "target": "node-01", "decision": "allowed", "timestamp_unix": 1_700_000_000 + idx});
        server.post_created("/api/v2/audit/events", &ev).await;
    }
    let recent = client.list_audit_events(Some(10)).await.expect("audit");
    assert_eq!(recent.len(), 10);
    assert_eq!(
        (recent[0].id.as_str(), recent[9].id.as_str()),
        ("aud-12", "aud-3")
    );
    assert_eq!(recent[0].kind, "action.run");

    for (q, expected) in [("limit=0", 1), ("limit=5000", 12)] {
        let path = format!("/api/v2/audit/events?{q}");
        let (st, val) = server
            .send_json(Method::GET, &path, Some(API_TOKEN), None)
            .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(val.as_array().expect("array").len(), expected);
    }

    let chk = json!({"id": "chk-1", "name": "Hub health", "check_type": "http", "target": "https://hub.example.test/healthz", "interval_seconds": 60, "enabled": true, "last_status": "up", "last_run_unix": 1_700_000_011});
    server.post_created("/api/v2/synthetic-checks", &chk).await;
    assert_eq!(
        client.list_health_checks().await.expect("list checks"),
        vec![HealthCheckSummary {
            id: "chk-1".into(),
            name: "Hub health".into(),
            check_type: "http".into(),
            target: "https://hub.example.test/healthz".into(),
            interval_seconds: 60,
            enabled: true,
            last_status: Some("up".into()),
            last_run_unix: Some(1_700_000_011),
        }]
    );
}

/// Risk: container filter bugs or inaccurate PQ security posture mislead operators about
/// workload health and cryptographic compliance.
#[tokio::test]
async fn containers_filtering_and_security_posture_report_exact_state() {
    let tokens = Arc::new(TokenRegistry::default());
    tokens.allow(API_TOKEN);
    let store = Arc::new(MemoryStore::new());
    let state = V2CompatState::with_dependencies(tokens, Some(store), None, true, true);
    assert!(state.store().is_some() && state.connectors().is_none());
    assert!(state.tls_enabled() && state.strict_pq());

    state.set_containers(vec![
        ContainerSummary {
            id: "ctr-1".into(),
            host_asset_id: "node-01".into(),
            name: "caddy".into(),
            image: "caddy:2".into(),
            state: "running".into(),
            status: "Up 2 days".into(),
            ports: vec!["443/tcp".into()],
        },
        ContainerSummary {
            id: "ctr-2".into(),
            host_asset_id: "node-01".into(),
            name: "backup-job".into(),
            image: "restic:latest".into(),
            state: "exited".into(),
            status: "Exited (0)".into(),
            ports: Vec::new(),
        },
    ]);
    let server = CompatTestServer::start(state).await;
    let extra = json!({"id": "ctr-3", "host_asset_id": "node-02", "name": "metrics", "image": "prometheus:3", "state": "running", "status": "Up 1 hour", "ports": ["9090/tcp"]});
    server.post_created("/api/v2/containers", &extra).await;

    let (st, all) = server
        .send_json(Method::GET, "/api/v2/containers", Some(API_TOKEN), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_value::<Vec<ContainerSummary>>(all)
            .expect("all")
            .len(),
        3
    );

    let (st, filtered) = server
        .send_json(
            Method::GET,
            "/api/v2/containers?host_id=node-01&running_only=true",
            Some(API_TOKEN),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let filtered: Vec<ContainerSummary> = serde_json::from_value(filtered).expect("filtered");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, "ctr-1");

    let (bad_st, _) = server
        .send_json(
            Method::GET,
            "/api/v2/containers?running_only=maybe",
            Some(API_TOKEN),
            None,
        )
        .await;
    assert_eq!(bad_st, StatusCode::BAD_REQUEST);

    let (pst_st, pst_json) = server
        .send_json(
            Method::GET,
            "/api/v2/security/posture",
            Some(API_TOKEN),
            None,
        )
        .await;
    assert_eq!(pst_st, StatusCode::OK);
    let posture: SecurityPostureResponse = serde_json::from_value(pst_json).expect("posture");
    assert_eq!(
        posture,
        SecurityPostureResponse {
            pq_tls_enabled: true,
            strict_pq_enforced: true,
            key_exchange_group: PQ_KEY_EXCHANGE_GROUP.to_owned(), // gitleaks:allow
            at_rest_cipher: AT_REST_CIPHER.to_owned(),
        }
    );

    server.state.set_security_posture(SecurityPostureResponse {
        pq_tls_enabled: false,
        strict_pq_enforced: false,
        key_exchange_group: String::new(),
        at_rest_cipher: AT_REST_CIPHER.to_owned(),
    });
    assert!(!server.state.tls_enabled() && !server.state.strict_pq());
    let (_, down) = server
        .send_json(
            Method::GET,
            "/api/v2/security/posture",
            Some(API_TOKEN),
            None,
        )
        .await;
    assert_eq!(down["pq_tls_enabled"], false);
    assert_eq!(down["strict_pq_enforced"], false);
    assert_eq!(down["key_exchange_group"], "");
}

/// Risk: missing or late bearer checks expose fleet inventory, audit records, or posture data,
/// or parse untrusted JSON bodies before authentication.
#[tokio::test]
async fn every_compat_route_rejects_unauthenticated_and_revoked_tokens() {
    let server = CompatTestServer::start(V2CompatState::with_token(API_TOKEN)).await;
    let unauth = HubClient::new(&server.base_url(), None).expect("unauth client");
    assert!(matches!(
        unauth.list_topology_edges().await,
        Err(ClientError::Unauthorized)
    ));
    assert!(matches!(
        unauth.list_services().await,
        Err(ClientError::Unauthorized)
    ));
    assert!(matches!(
        unauth.list_audit_events(Some(10)).await,
        Err(ClientError::Unauthorized)
    ));
    assert!(matches!(
        unauth.list_health_checks().await,
        Err(ClientError::Unauthorized)
    ));

    for path in [
        "/api/v2/edges",
        "/api/v2/web-services",
        "/api/v2/containers",
        "/api/v2/audit/events",
        "/api/v2/synthetic-checks",
        "/api/v2/security/posture",
    ] {
        let (missing, _) = server.send_raw(Method::GET, path, None, None).await;
        assert_eq!(missing, StatusCode::UNAUTHORIZED, "GET {path} missing");
        let (wrong, _) = server
            .send_raw(Method::GET, path, Some("wrong-token"), None)
            .await;
        assert_eq!(wrong, StatusCode::UNAUTHORIZED, "GET {path} wrong");
    }

    for path in [
        "/api/v2/edges",
        "/api/v2/web-services",
        "/api/v2/containers",
        "/api/v2/audit/events",
        "/api/v2/synthetic-checks",
    ] {
        let (missing, _) = server
            .send_raw(Method::POST, path, None, Some(b"{not-json"))
            .await;
        assert_eq!(missing, StatusCode::UNAUTHORIZED, "POST {path} unauth body");
    }

    server.state.revoke_token(API_TOKEN);
    let (revoked, _) = server
        .send_raw(
            Method::GET,
            "/api/v2/security/posture",
            Some(API_TOKEN),
            None,
        )
        .await;
    assert_eq!(revoked, StatusCode::UNAUTHORIZED);
}

/// Risk: malformed payloads could create self-loop topology edges, unsafe service URLs,
/// invalid check intervals, or negative audit timestamps.
#[tokio::test]
async fn post_handlers_reject_invalid_payloads() {
    let server = CompatTestServer::start(V2CompatState::with_token(API_TOKEN)).await;
    let cases = [
        (
            "/api/v2/edges",
            json!({"id": "e1", "source_asset_id": "node-01", "target_asset_id": "node-01", "relationship_type": "hosts"}),
        ),
        (
            "/api/v2/web-services",
            json!({"id": "s1", "name": "Bad", "category": "Web", "status": "online", "host_asset_id": "node-01", "url": "javascript:alert(1)"}),
        ),
        (
            "/api/v2/synthetic-checks",
            json!({"id": "c1", "name": "Zero", "check_type": "http", "target": "https://hub.example.test/healthz", "interval_seconds": 0, "enabled": true}),
        ),
        (
            "/api/v2/audit/events",
            json!({"id": "a1", "type": "login", "timestamp_unix": -5}),
        ),
    ];
    for (path, payload) in cases {
        let (status, _) = server
            .send_json(Method::POST, path, Some(API_TOKEN), Some(&payload))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "POST {path}: {payload}");
    }
}
