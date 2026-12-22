//! Loopback HTTP integration tests for the connector API sub-router.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use labtether_connector_docker::{DockerClient, PortainerClient};
use labtether_connector_integrations::{
    HomeAssistantClient, HomeAssistantConfig, ProbeConfig, WebServiceProbe,
};
use labtether_connector_proxmox::{ProxmoxClient, ProxmoxConfig};
use labtether_connector_storage::{PbsClient, TrueNasClient};
use serde_json::{Value, json};

use super::test_support::{TestServer, mock_docker_router, mock_proxmox_router};
use super::{ConnectorKind, ConnectorSummary, ConnectorsApiState, connectors_router};

/// Risk: an unauthenticated, wrong-token, or revoked-token caller could list
/// connectors, invoke container actions, or issue outbound probes before auth runs.
#[tokio::test]
async fn all_connector_routes_reject_missing_and_invalid_bearer_tokens() {
    let state = ConnectorsApiState::with_token("valid-api-token");
    state.allow_token("revoked-api-token");
    state.revoke_token("revoked-api-token");
    let server = TestServer::start(connectors_router(state)).await;

    let routes = [
        ("GET", "/api/v2/connectors"),
        ("GET", "/api/v2/connectors/proxmox/pve-1/nodes"),
        ("GET", "/api/v2/connectors/proxmox/pve-1/nodes/pve01/guests"),
        ("GET", "/api/v2/connectors/docker/dk-1/containers"),
        (
            "POST",
            "/api/v2/connectors/docker/dk-1/containers/0123456789ab/restart",
        ),
        ("GET", "/api/v2/connectors/truenas/tn-1/pools"),
        ("GET", "/api/v2/connectors/pbs/pbs-1/datastores"),
        ("GET", "/api/v2/connectors/homeassistant/ha-1/states"),
        ("POST", "/api/v2/connectors/probe"),
    ];

    for (method, path) in routes {
        for token in [None, Some("wrong-token"), Some("revoked-api-token")] {
            let (status, _) = server.send(method, path, token, None).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED.as_u16(),
                "expected 401 for {method} {path} with token {token:?}"
            );
        }
    }

    // Auth must execute before reading or parsing request bodies.
    let oversized = vec![b'x'; 70 * 1024];
    let (status, _) = server
        .send("POST", "/api/v2/connectors/probe", None, Some(&oversized))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
}

/// Risk: connector listing or debug formatting could leak API tokens, secrets,
/// or embedded URL credentials.
#[tokio::test]
async fn connector_summaries_omit_secrets_and_embedded_credentials() {
    let state = ConnectorsApiState::with_token("api-token");
    state
        .register_proxmox(
            "pve-1",
            "Cluster A",
            ProxmoxClient::new(ProxmoxConfig {
                base_url: "https://pve01.example.test:8006".to_owned(),
                token_id: "reader@pam!hub".to_owned(),
                token_secret: "pve-secret-sentinel".to_owned(),
                ca_pem: None,
                strict_pq: false,
            })
            .expect("proxmox client"),
        )
        .expect("register proxmox");
    state
        .register_docker(
            "dk-1",
            "Docker 1",
            DockerClient::new("http://192.0.2.10:2375").expect("docker client"),
        )
        .expect("register docker");
    state
        .register_portainer(
            "pt-1",
            "Portainer 1",
            PortainerClient::new(
                "https://portainer01.example.test:9443",
                "portainer-secret-sentinel",
            )
            .expect("portainer client"),
        )
        .expect("register portainer");
    state
        .register_truenas(
            "tn-1",
            "NAS 1",
            TrueNasClient::new(
                "https://user:secret-userinfo@nas01.example.test",
                "truenas-secret-sentinel",
            )
            .expect("truenas client"),
        )
        .expect("register truenas");
    state
        .register_pbs(
            "pbs-1",
            "Backup 1",
            PbsClient::new(
                "https://pbs01.example.test:8007",
                "reader@pbs!hub",
                "pbs-secret-sentinel",
            )
            .expect("pbs client"),
        )
        .expect("register pbs");
    state
        .register_home_assistant(
            "ha-1",
            "Home 1",
            HomeAssistantClient::new(HomeAssistantConfig::new(
                "https://ha01.example.test:8123",
                "ha-secret-sentinel",
            ))
            .expect("ha client"),
        )
        .expect("register ha");

    let debug_dump = format!("{state:?}");
    let server = TestServer::start(connectors_router(state)).await;
    let (status, body) = server
        .send("GET", "/api/v2/connectors", Some("api-token"), None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());

    let raw = String::from_utf8(body.clone()).expect("utf8 body");
    for secret in [
        "pve-secret-sentinel",
        "portainer-secret-sentinel",
        "truenas-secret-sentinel",
        "pbs-secret-sentinel",
        "ha-secret-sentinel",
        "secret-userinfo",
        "reader@pam!hub",
        "reader@pbs!hub",
    ] {
        assert!(!raw.contains(secret), "response leaked {secret}");
        assert!(!debug_dump.contains(secret), "debug output leaked {secret}");
    }

    let summaries: Vec<ConnectorSummary> = serde_json::from_slice(&body).expect("decode summaries");
    assert_eq!(summaries.len(), 6);
    assert_eq!(summaries[0].kind, ConnectorKind::Proxmox);
    assert_eq!(summaries[1].kind, ConnectorKind::Docker);
    assert_eq!(summaries[2].kind, ConnectorKind::Portainer);
    let truenas = summaries
        .iter()
        .find(|s| s.id == "tn-1")
        .expect("truenas summary");
    assert_eq!(truenas.base_url, "https://nas01.example.test/");
}

/// Risk: `/api/v2/connectors/probe` could be abused as an SSRF primitive against
/// cloud metadata services, local files, or private hosts.
#[tokio::test]
async fn probe_route_blocks_ssrf_targets() {
    let state = ConnectorsApiState::with_token("api-token");
    let server = TestServer::start(connectors_router(state.clone())).await;

    for blocked in [
        "file:///etc/passwd",
        "http://127.0.0.1:8080/health",
        "http://[::1]:8080/health",
        "http://169.254.169.254/latest/meta-data/",
        "http://metadata.google.internal/computeMetadata/v1/",
        "http://10.0.0.1/",
    ] {
        let payload = serde_json::to_vec(&json!({ "url": blocked })).expect("serialize body");
        let (status, _) = server
            .send(
                "POST",
                "/api/v2/connectors/probe",
                Some("api-token"),
                Some(&payload),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN.as_u16(),
            "expected SSRF block for {blocked}"
        );
    }

    let bad = serde_json::to_vec(&json!({ "url": "not-a-url" })).expect("serialize bad body");
    let (status, _) = server
        .send(
            "POST",
            "/api/v2/connectors/probe",
            Some("api-token"),
            Some(&bad),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let probe = WebServiceProbe::new(ProbeConfig {
        allow_private: true,
        ..ProbeConfig::default()
    })
    .expect("private-enabled probe");
    state.set_probe(probe);

    for always_blocked in [
        "file:///etc/passwd",
        "http://169.254.169.254/latest/meta-data/",
    ] {
        let payload =
            serde_json::to_vec(&json!({ "url": always_blocked })).expect("serialize body");
        let (status, _) = server
            .send(
                "POST",
                "/api/v2/connectors/probe",
                Some("api-token"),
                Some(&payload),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN.as_u16());
    }

    let target = TestServer::start(Router::new().route("/ping", get(|| async { "ok" }))).await;
    let payload =
        serde_json::to_vec(&json!({ "url": format!("{}/ping", target.base_url()) })).expect("body");
    let (status, body) = server
        .send(
            "POST",
            "/api/v2/connectors/probe",
            Some("api-token"),
            Some(&payload),
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let parsed: Value = serde_json::from_slice(&body).expect("probe result");
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["status_code"], 200);
    assert_eq!(parsed["body_preview"], "ok");
}

/// Risk: Proxmox route wiring or auth forwarding errors would break node/guest
/// discovery or reflect upstream credentials.
#[tokio::test]
async fn proxmox_routes_proxy_nodes_and_guests_over_loopback() {
    let expected_auth: Arc<str> = Arc::from("PVEAPIToken=reader@pam!hub=pve-test-secret");
    let mock = TestServer::start(mock_proxmox_router(expected_auth)).await;

    let state = ConnectorsApiState::with_token("api-token");
    state
        .register_proxmox(
            "pve-lab",
            "Lab Cluster",
            ProxmoxClient::new(ProxmoxConfig {
                base_url: mock.base_url(),
                token_id: "reader@pam!hub".to_owned(),
                token_secret: "pve-test-secret".to_owned(),
                ca_pem: None,
                strict_pq: false,
            })
            .expect("proxmox client"),
        )
        .expect("register proxmox");
    let server = TestServer::start(connectors_router(state)).await;

    let (status, body) = server
        .send(
            "GET",
            "/api/v2/connectors/proxmox/pve-lab/nodes",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let nodes: Value = serde_json::from_slice(&body).expect("decode nodes");
    assert_eq!(nodes[0]["node"], "pve01");

    let (status, body) = server
        .send(
            "GET",
            "/api/v2/connectors/proxmox/pve-lab/nodes/pve01/guests",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    assert!(!String::from_utf8_lossy(&body).contains("pve-test-secret"));
    let guests: Value = serde_json::from_slice(&body).expect("decode guests");
    assert_eq!(guests.as_array().expect("guest array").len(), 2);
    assert_eq!(guests[0]["kind"], "qemu");
    assert_eq!(guests[0]["vmid"], 100);
    assert_eq!(guests[1]["kind"], "lxc");
    assert_eq!(guests[1]["vmid"], 200);

    let (missing, _) = server
        .send(
            "GET",
            "/api/v2/connectors/proxmox/missing/nodes",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(missing, StatusCode::NOT_FOUND.as_u16());

    let (bad_node, _) = server
        .send(
            "GET",
            "/api/v2/connectors/proxmox/pve-lab/nodes/bad..node/guests",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(bad_node, StatusCode::BAD_REQUEST.as_u16());
}

/// Risk: Docker proxy bugs could drop query filters, miss the target container,
/// or allow invalid container IDs or unsupported lifecycle actions through.
#[tokio::test]
async fn docker_routes_proxy_containers_and_actions_over_loopback() {
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let mock = TestServer::start(mock_docker_router(Arc::clone(&recorded))).await;

    let state = ConnectorsApiState::with_token("api-token");
    state
        .register_docker(
            "dk-lab",
            "Lab Docker",
            DockerClient::new(&mock.base_url()).expect("docker client"),
        )
        .expect("register docker");
    let server = TestServer::start(connectors_router(state)).await;

    let (status, body) = server
        .send(
            "GET",
            "/api/v2/connectors/docker/dk-lab/containers",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let containers: Value = serde_json::from_slice(&body).expect("decode containers");
    assert_eq!(containers[0]["Id"], "0123456789abcdef");

    let (status, _) = server
        .send(
            "GET",
            "/api/v2/connectors/docker/dk-lab/containers?all=false",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());

    let (bad_query, _) = server
        .send(
            "GET",
            "/api/v2/connectors/docker/dk-lab/containers?all=maybe",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(bad_query, StatusCode::BAD_REQUEST.as_u16());

    let (status, body) = server
        .send(
            "POST",
            "/api/v2/connectors/docker/dk-lab/containers/0123456789ab/restart",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let action_resp: Value = serde_json::from_slice(&body).expect("decode action response");
    assert_eq!(action_resp["status"], "applied");
    assert_eq!(action_resp["action"], "restart");

    let (bad_id, _) = server
        .send(
            "POST",
            "/api/v2/connectors/docker/dk-lab/containers/not-hex/restart",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(bad_id, StatusCode::BAD_REQUEST.as_u16());

    let (bad_action, _) = server
        .send(
            "POST",
            "/api/v2/connectors/docker/dk-lab/containers/0123456789ab/rm",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(bad_action, StatusCode::BAD_REQUEST.as_u16());

    let (missing, _) = server
        .send(
            "GET",
            "/api/v2/connectors/docker/unknown/containers",
            Some("api-token"),
            None,
        )
        .await;
    assert_eq!(missing, StatusCode::NOT_FOUND.as_u16());

    let calls = recorded.lock().expect("lock recorded").clone();
    assert_eq!(
        calls,
        vec![
            "GET /containers/json?all=true",
            "GET /containers/json?all=false",
            // The name of the container, for the audit log.
            "GET /containers/json?all=true",
            "POST /containers/0123456789ab/restart",
        ]
    );
}
