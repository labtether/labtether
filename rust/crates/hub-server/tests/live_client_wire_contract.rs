//! Live strict post-quantum HTTPS wire contract test verifying that every typed
//! `HubClient` endpoint and `send_raw_request` decodes real seeded Hub records.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use http::{Method, Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use labtether_client_core::{HubClient, HubHealth};
use labtether_hub_db::{MemoryStore, unix_now};
use labtether_hub_server::routes_v2_compat::{AT_REST_CIPHER, PQ_KEY_EXCHANGE_GROUP};
use labtether_hub_server::{AppState, TestHub};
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

const API_TOKEN: &str = "api-tok";
const AGENT_TOKEN: &str = "agent-tok";
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

struct TestPki {
    ca_pem: String,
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

    let ca_pem = ca.pem();
    TestPki {
        roots: root_cert_store_from_pem(ca_pem.as_bytes()).expect("CA roots"),
        server_certs: load_pem_certs(cert.pem().as_bytes()).expect("leaf PEM"),
        server_key: load_pem_private_key(key.serialize_pem().as_bytes()).expect("key PEM"),
        ca_pem,
    }
}

struct PqSeeder {
    addr: SocketAddr,
    connector: TlsConnector,
}

impl PqSeeder {
    fn new(addr: SocketAddr, roots: RootCertStore) -> Self {
        let tls = pq_client_config(roots, true).expect("strict PQ client config");
        Self {
            addr,
            connector: TlsConnector::from(Arc::new(tls)),
        }
    }

    async fn post_json(
        &self,
        path: &str,
        token: &str,
        expected: StatusCode,
        payload: Value,
    ) -> Value {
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

        let req = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::HOST, "localhost")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&payload).expect("JSON")))
            .expect("HTTP request");
        let resp = sender.send_request(req).await.expect("send POST");
        let status = resp.status();
        let raw = to_bytes(Body::new(resp.into_body()), MAX_BODY_BYTES)
            .await
            .expect("read body");
        assert_eq!(
            status,
            expected,
            "POST {path} returned {status}: {}",
            String::from_utf8_lossy(&raw)
        );
        serde_json::from_slice(&raw).expect("decode JSON")
    }

    async fn post_created(&self, path: &str, payload: Value) -> Value {
        self.post_json(path, API_TOKEN, StatusCode::CREATED, payload)
            .await
    }
}

fn heartbeat(asset_id: &str, name: &str, status: &str) -> Value {
    serde_json::to_value(HeartbeatData {
        asset_id: asset_id.to_owned(),
        r#type: "server".to_owned(),
        name: name.to_owned(),
        source: "agent".to_owned(),
        status: status.to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        ..HeartbeatData::default()
    })
    .expect("encode heartbeat")
}

async fn seed_all_records(seeder: &PqSeeder) -> String {
    for (id, name, status) in [
        ("node-pve01", "pve01", "online"),
        ("node-nas01", "nas01", "degraded"),
    ] {
        seeder
            .post_json(
                "/api/v2/agents/heartbeat",
                AGENT_TOKEN,
                StatusCode::OK,
                heartbeat(id, name, status),
            )
            .await;
    }

    let action = seeder
        .post_created(
            "/api/v2/actions",
            json!({
                "name": "Reload Proxy",
                "description": "Reloads reverse proxy configuration",
                "steps": [
                    { "name": "reload", "target": "node-pve01", "command": "systemctl reload caddy" },
                    { "name": "verify", "target": "node-pve01", "command": "systemctl is-active caddy" },
                    { "name": "sync", "target": "node-nas01", "command": "sync" }
                ]
            }),
        )
        .await;
    let action_id = action["id"].as_str().expect("action id").to_owned();

    let ends_unix = unix_now() + 3_600;
    let seeds = [
        (
            "/api/v2/groups",
            json!({
                "name": "Core Storage",
                "description": "Primary lab storage hosts",
                "asset_ids": ["node-pve01", "node-nas01"]
            }),
        ),
        (
            "/api/v2/edges",
            json!({
                "id": "edge-1",
                "source_asset_id": "node-pve01",
                "target_asset_id": "node-nas01",
                "relationship_type": "mounts",
                "criticality": "high",
                "origin": "manual"
            }),
        ),
        (
            "/api/v2/web-services",
            json!({
                "id": "svc-1",
                "name": "Reverse Proxy",
                "category": "network",
                "status": "online",
                "host_asset_id": "node-pve01",
                "url": "https://proxy.example.test"
            }),
        ),
        (
            "/api/v2/containers",
            json!({
                "id": "ctr-1",
                "host_asset_id": "node-pve01",
                "name": "caddy",
                "image": "caddy:2-alpine",
                "state": "running",
                "status": "Up 2 hours",
                "ports": ["443/tcp"]
            }),
        ),
        (
            "/api/v2/schedules",
            json!({
                "name": "Nightly Scrub Check",
                "cron_expr": "0 3 * * *",
                "command": "zpool status",
                "targets": ["node-nas01"],
                "enabled": true
            }),
        ),
        (
            "/api/v2/webhooks",
            json!({
                "name": "Alert Hook",
                "url": "https://hooks.example.test/alerts",
                "events": ["alert.firing"],
                "secret": "webhook-signing-secret",
                "enabled": true
            }),
        ),
        (
            "/api/v2/alerts/rules",
            json!({
                "name": "High CPU",
                "metric": "cpu_percent",
                "comparator": "gte",
                "threshold": 90.0,
                "severity": "warning",
                "asset_id": "node-pve01",
                "enabled": true
            }),
        ),
        (
            "/api/v2/alerts/silences",
            json!({
                "matcher": "node-nas01",
                "reason": "Scheduled disk scrub",
                "ends_unix": ends_unix
            }),
        ),
        (
            "/api/v2/alerts/silences",
            json!({
                "matcher": "severity=critical",
                "reason": "Kernel patch window",
                "ends_unix": ends_unix
            }),
        ),
        (
            "/api/v2/logs",
            json!({
                "asset_id": "node-nas01",
                "source": "systemd",
                "level": "warning",
                "message": "disk queue high"
            }),
        ),
        (
            "/api/v2/audit/events",
            json!({
                "id": "audit-1",
                "type": "action.run",
                "actor_id": "demo-admin",
                "target": "node-pve01",
                "decision": "allowed",
                "timestamp_unix": 0
            }),
        ),
        (
            "/api/v2/synthetic-checks",
            json!({
                "id": "chk-1",
                "name": "Hub Health",
                "check_type": "https",
                "target": "https://hub.example.test/healthz",
                "interval_seconds": 60,
                "enabled": true,
                "last_status": "up",
                "last_run_unix": 1_700_000_000
            }),
        ),
    ];

    for (path, payload) in seeds {
        seeder.post_created(path, payload).await;
    }
    action_id
}

/// Risk: wire schema drift between Hub HTTP routes and `HubClient` DTOs silently breaks
/// desktop, CLI, and iOS FFI decoding once live records are returned over strict PQ TLS 1.3.
#[tokio::test]
async fn hub_client_typed_endpoints_and_raw_request_decode_seeded_records_over_strict_pq_tls() {
    let pki = generate_test_pki();
    let hub = TestHub::start_pq_tls_with_certs(
        Arc::new(MemoryStore::new()),
        API_TOKEN,
        AGENT_TOKEN,
        pki.server_certs,
        pki.server_key,
        true,
    )
    .await;

    let seeder = PqSeeder::new(hub.addr, pki.roots);
    let action_id = seed_all_records(&seeder).await;

    let client = HubClient::with_ca_pem(
        &hub.base_url(),
        Some(API_TOKEN.into()),
        pki.ca_pem.as_bytes(),
        true,
    )
    .expect("strict PQ HubClient");

    let health = client.health().await.expect("health");
    assert_eq!(health.status, "ok");
    assert!(!health.version.is_empty());

    let who = client.whoami().await.expect("whoami");
    assert_eq!(
        (who.role.as_str(), who.auth_type.as_str()),
        ("admin", "bearer_token")
    );
    assert_eq!(who.scopes, vec!["*"]);

    let nodes = client.list_nodes().await.expect("list_nodes");
    assert_eq!(nodes.len(), 2);

    let alerts = client.list_alerts().await.expect("list_alerts");
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].asset_id, "node-nas01");
    assert!(alerts[0].active);

    let groups = client.list_groups().await.expect("list_groups");
    assert_eq!(groups.len(), 1);
    assert_eq!(
        (
            groups[0].name.as_str(),
            groups[0].slug.as_str(),
            groups[0].node_count
        ),
        ("Core Storage", "core-storage", 2)
    );
    assert!(groups[0].updated_unix > 0);

    let edges = client
        .list_topology_edges()
        .await
        .expect("list_topology_edges");
    assert_eq!(edges.len(), 1);
    assert_eq!(
        (edges[0].id.as_str(), edges[0].relationship_type.as_str()),
        ("edge-1", "mounts")
    );

    let services = client.list_services().await.expect("list_services");
    assert_eq!(services.len(), 1);
    assert_eq!(
        (services[0].id.as_str(), services[0].url.as_deref()),
        ("svc-1", Some("https://proxy.example.test"))
    );

    let containers = client.list_containers().await.expect("list_containers");
    assert_eq!(containers.len(), 1);
    assert_eq!(
        (
            containers[0].id.as_str(),
            containers[0].name.as_str(),
            containers[0].state.as_str()
        ),
        ("ctr-1", "caddy", "running")
    );
    assert_eq!(containers[0].ports, vec!["443/tcp"]);

    let actions = client.list_actions().await.expect("list_actions");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].id, action_id);
    assert_eq!(actions[0].step_count, 3);
    assert_eq!(actions[0].created_by, "api-token");
    assert_eq!(actions[0].targets, vec!["node-pve01", "node-nas01"]);

    let run = client.run_action(&action_id).await.expect("run_action");
    assert_eq!(run.action_id, action_id);
    assert_eq!(run.status.as_deref(), Some("queued"));
    assert_eq!(run.step_count, Some(3));

    let schedules = client.list_schedules().await.expect("list_schedules");
    assert_eq!(schedules.len(), 1);
    assert_eq!(schedules[0].name, "Nightly Scrub Check");
    assert_eq!(schedules[0].cron_expr, "0 3 * * *");
    assert!(schedules[0].enabled);

    let webhooks = client.list_webhooks().await.expect("list_webhooks");
    assert_eq!(webhooks.len(), 1);
    assert_eq!(webhooks[0].name, "Alert Hook");
    assert_eq!(webhooks[0].created_by, "api-token");
    assert!(webhooks[0].enabled);
    assert_eq!(webhooks[0].events, vec!["alert.firing"]);

    let rules = client.list_alert_rules().await.expect("list_alert_rules");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].status, "enabled");
    assert_eq!(rules[0].kind, "cpu_percent");
    assert_eq!(rules[0].severity, "warning");
    assert_eq!(rules[0].target_scope, "node-pve01");
    assert!(rules[0].updated_unix > 0);

    let silences = client.list_alert_silences().await.expect("list_silences");
    assert_eq!(silences.len(), 2);
    assert_eq!(
        silences[0].matchers.get("asset_id").map(String::as_str),
        Some("node-nas01")
    );
    assert_eq!(silences[0].reason.as_deref(), Some("Scheduled disk scrub"));
    assert_eq!(
        silences[1].matchers.get("severity").map(String::as_str),
        Some("critical")
    );

    let logs = client
        .list_logs(Some("node-nas01"), Some("warn"), Some(20))
        .await
        .expect("logs");
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].asset_id, "node-nas01");
    assert_eq!(logs[0].level, "warn");
    assert_eq!(logs[0].message, "disk queue high");

    let audit = client.list_audit_events(Some(20)).await.expect("audit");
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].id, "audit-1");
    assert_eq!(audit[0].kind, "action.run");
    assert_eq!(audit[0].decision.as_deref(), Some("allowed"));
    assert!(audit[0].timestamp_unix > 0);

    let checks = client.list_health_checks().await.expect("health_checks");
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].id, "chk-1");
    assert_eq!(checks[0].check_type, "https");
    assert_eq!(checks[0].last_status.as_deref(), Some("up"));

    let posture = client.get_security_posture().await.expect("posture");
    assert!(posture.pq_tls_enabled && posture.strict_pq_enforced);
    assert_eq!(posture.key_exchange_group, PQ_KEY_EXCHANGE_GROUP);
    assert_eq!(posture.at_rest_cipher, AT_REST_CIPHER);

    assert!(
        client
            .list_connected_agents()
            .await
            .expect("connected")
            .is_empty()
    );

    let backup = client.export_backup_json().await.expect("backup");
    assert_eq!(backup["assets"].as_array().map(Vec::len), Some(2));
    assert_eq!(backup["alerts"].as_array().map(Vec::len), Some(1));

    let raw = client
        .send_raw_request("GET", "/healthz", &[], None, 65536)
        .await
        .expect("raw");
    assert_eq!(raw.status, 200);
    let raw_health: HubHealth = serde_json::from_slice(&raw.body).expect("decode raw healthz");
    assert_eq!(raw_health.status, "ok");
    assert_eq!(raw_health.version, health.version);
}

/// Risk: `AppState::with_store_and_tls` misreporting disabled or relaxed TLS posture hides
/// plaintext or non-strict Hub deployments from clients checking `/api/v2/security/posture`.
#[test]
fn app_state_with_store_and_tls_reflects_configured_posture() {
    let plaintext = AppState::with_store_and_tls(
        Arc::new(MemoryStore::new()),
        API_TOKEN,
        AGENT_TOKEN,
        false,
        false,
    );
    let plain_posture = plaintext.v2_compat().security_posture();
    assert!(!plain_posture.pq_tls_enabled && !plain_posture.strict_pq_enforced);
    assert!(plain_posture.key_exchange_group.is_empty());
    assert_eq!(plain_posture.at_rest_cipher, AT_REST_CIPHER);

    let non_strict = AppState::with_store_and_tls(
        Arc::new(MemoryStore::new()),
        API_TOKEN,
        AGENT_TOKEN,
        true,
        false,
    );
    let non_strict_posture = non_strict.v2_compat().security_posture();
    assert!(non_strict_posture.pq_tls_enabled && !non_strict_posture.strict_pq_enforced);
    assert_eq!(non_strict_posture.key_exchange_group, PQ_KEY_EXCHANGE_GROUP);
}
