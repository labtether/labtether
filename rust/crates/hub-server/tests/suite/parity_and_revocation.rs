//! Integration tests for unified `TokenRegistry` WS revocation and iOS/Home Assistant
//! parity routes (discovery, CA, push relay, Live Activities, pending agents, Docker v1,
//! Web Services v1, `/api/v2/assets/{id}`, and `/api/v2/updates/plans/{id}`).

use std::sync::Arc;

use axum::routing::post;
use axum::{Json, Router};
use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use labtether_client_core::endpoints::{ContainerSummary, ServiceSummary};
use labtether_hub_db::{StoredAsset, unix_now};
use labtether_hub_server::routes_parity::PendingAgentRecord;
use labtether_hub_server::routes_parity::push::{Push, PushRelayForwarder, PushType};
use labtether_hub_server::{TestHub, serve_pq_tls};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::pki::shared_test_pki;

const API_TOKEN: &str = "api-token-parity";
const AGENT_TOKEN: &str = "agent-token-parity";

async fn req_json(
    method: Method,
    url: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut builder = Request::builder().method(method).uri(url);
    if let Some(tok) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {tok}"));
    }
    let bytes = if let Some(val) = body {
        builder = builder.header(CONTENT_TYPE, "application/json");
        Bytes::from(serde_json::to_vec(&val).expect("encode body"))
    } else {
        Bytes::new()
    };
    let req = builder.body(Full::new(bytes)).expect("build request");
    let resp = client.request(req).await.expect("send request");
    let status = resp.status();
    let raw = resp
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes();
    let parsed = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&raw)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&raw).into_owned()))
    };
    (status, parsed)
}

/// Risk: `TokenRegistry` split-brain between `HubEngine` and `WsApiState` lets revoked agent
/// tokens keep reconnecting to `/api/v2/agents/ws`.
#[tokio::test]
async fn revoke_agent_token_immediately_blocks_agents_ws_reconnect() {
    let hub = TestHub::start(API_TOKEN, AGENT_TOKEN).await;
    let ws_url = format!("ws://{}/api/v2/agents/ws", hub.addr);

    let mut req1 = ws_url.as_str().into_client_request().expect("ws req");
    req1.headers_mut().insert(
        AUTHORIZATION,
        format!("Bearer {AGENT_TOKEN}").parse().expect("auth hdr"),
    );
    let tcp1 = TcpStream::connect(hub.addr).await.expect("tcp connect 1");
    let (mut ws1, resp1) = client_async(req1, tcp1).await.expect("initial ws connect");
    assert_eq!(resp1.status(), StatusCode::SWITCHING_PROTOCOLS);
    let _ = ws1.close(None).await;

    // Revoke via AppState: must immediately reject WS reconnects with 401.
    hub.state.revoke_agent_token(AGENT_TOKEN);

    let mut req2 = ws_url.as_str().into_client_request().expect("ws req 2");
    req2.headers_mut().insert(
        AUTHORIZATION,
        format!("Bearer {AGENT_TOKEN}").parse().expect("auth hdr 2"),
    );
    let tcp2 = TcpStream::connect(hub.addr).await.expect("tcp connect 2");
    let err = client_async(req2, tcp2)
        .await
        .expect_err("revoked agent token must be rejected on /api/v2/agents/ws");
    match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        other => panic!("expected HTTP 401 rejection, got {other:?}"),
    }
}

/// Risk: iOS/HA routes for discovery, CA download, push relay registration, Live Activities,
/// pending agent approvals, Docker v1, Web Services v1, asset sysops, and update plan actions
/// break client flows if response shapes or auth checks regress.
#[tokio::test]
async fn parity_routes_cover_ios_and_ha_contracts() {
    let hub = TestHub::start(API_TOKEN, AGENT_TOKEN).await;
    let base = hub.base_url();

    // 1. Discovery + CA certificate
    let (st, disc) = req_json(Method::GET, &format!("{base}/api/v1/discover"), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disc["protocol_version"], 3);

    let (st_no_ca, _) = req_json(Method::GET, &format!("{base}/api/v1/ca"), None, None).await;
    assert_eq!(st_no_ca, StatusCode::NOT_FOUND);
    hub.state.parity().set_ca_pem(Some(
        "-----BEGIN CERTIFICATE-----\nDEMO\n-----END CERTIFICATE-----\n".to_owned(),
    ));
    let (st_ca, ca_val) = req_json(Method::GET, &format!("{base}/api/v1/ca"), None, None).await;
    assert_eq!(st_ca, StatusCode::OK);
    assert!(ca_val.as_str().unwrap_or("").contains("BEGIN CERTIFICATE"));

    // 2. Push device register + Live Activity PUT/DELETE
    let relay_id = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde";
    assert_eq!(relay_id.len(), 43);
    let (st, dev) = req_json(
        Method::POST,
        &format!("{base}/api/v1/devices/register"),
        Some(API_TOKEN),
        Some(json!({
            "device_id": "ios-dev-01",
            "platform": "ios",
            "relay_registration_id": relay_id,
            "bundle_id": "com.labtether.mobile",
            "environment": "production"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dev["registered"], true);
    assert_eq!(dev["push_transport"], "relay");

    let (st, la) = req_json(
        Method::PUT,
        &format!("{base}/live-activities/incidents/inc-42/activities/act-9"),
        Some(API_TOKEN),
        Some(json!({
            "device_id": "ios-dev-01",
            "relay_registration_id": relay_id,
            "bundle_id": "com.labtether.mobile",
            "environment": "production"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(la["registered"], true);
    assert_eq!(la["incident_id"], "inc-42");
    assert_eq!(la["activity_id"], "act-9");
    assert!(la["registration_id"].as_str().unwrap().starts_with("lat_"));

    let (st, _) = req_json(
        Method::DELETE,
        &format!("{base}/live-activities/incidents/inc-42/activities/act-9"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = req_json(
        Method::DELETE,
        &format!("{base}/api/v1/devices/register?device_id=ios-dev-01"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // 3. Pending agents: list, approve, reject
    hub.state
        .parity()
        .register_pending_agent(PendingAgentRecord {
            asset_id: "node-new-01".to_owned(),
            hostname: "edge01".to_owned(),
            platform: "linux".to_owned(),
            remote_ip: "192.0.2.21".to_owned(),
            device_fingerprint: Some("fp-1".to_owned()),
            identity_verified: true,
            requested_unix: unix_now(),
        });
    hub.state
        .parity()
        .register_pending_agent(PendingAgentRecord {
            asset_id: "node-bad-02".to_owned(),
            hostname: "rogue02".to_owned(),
            platform: "linux".to_owned(),
            remote_ip: "192.0.2.22".to_owned(),
            device_fingerprint: None,
            identity_verified: false,
            requested_unix: unix_now(),
        });
    let (st, pend) = req_json(
        Method::GET,
        &format!("{base}/api/v1/agents/pending"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pend["agents"].as_array().unwrap().len(), 2);

    let (st, app) = req_json(
        Method::POST,
        &format!("{base}/api/v1/agents/approve"),
        Some(API_TOKEN),
        Some(json!({ "asset_id": "node-new-01" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(app["status"], "approved");
    assert_eq!(app["identity_verified"], true);

    let (st, rej) = req_json(
        Method::POST,
        &format!("{base}/api/v1/agents/reject"),
        Some(API_TOKEN),
        Some(json!({ "asset_id": "node-bad-02" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rej["status"], "rejected");

    // 4. Docker v1 hosts, containers, lifecycle, stacks
    hub.state
        .store()
        .upsert_asset(StoredAsset {
            asset_id: "node-docker01".to_owned(),
            name: "docker01".to_owned(),
            status: "online".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["docker".to_owned()],
            last_seen_unix: unix_now(),
            ..StoredAsset::default()
        })
        .await
        .expect("seed docker host");
    hub.state.v2_compat().set_containers(vec![ContainerSummary {
        id: "ctr-pg".to_owned(),
        host_asset_id: "node-docker01".to_owned(),
        name: "postgres".to_owned(),
        image: "postgres:19-alpine".to_owned(),
        state: "running".to_owned(),
        status: "Up 2h".to_owned(),
        ports: vec!["5432/tcp".to_owned()],
    }]);

    let (st, hosts) = req_json(
        Method::GET,
        &format!("{base}/api/v1/docker/hosts"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hosts["hosts"].as_array().unwrap().len(), 1);

    let (st, ctrs) = req_json(
        Method::GET,
        &format!("{base}/api/v1/docker/hosts/node-docker01/containers"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ctrs["containers"][0]["name"], "postgres");

    // No Docker host is connected, so nothing can be stopped.
    let (st, act) = req_json(
        Method::POST,
        &format!("{base}/api/v1/docker/containers/ctr-pg/stop"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{act}");

    let (st, stacks) = req_json(
        Method::GET,
        &format!("{base}/api/v1/docker/stacks"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stacks["stacks"].as_array().unwrap().is_empty());

    // 5. Web Services v1 + overrides + categories + sync + alt-urls
    hub.state.v2_compat().set_web_services(vec![ServiceSummary {
        id: "web-01".to_owned(),
        name: "Grafana".to_owned(),
        category: "monitoring".to_owned(),
        status: "healthy".to_owned(),
        host_asset_id: "node-docker01".to_owned(),
        url: Some("https://metrics.example.test".to_owned()),
    }]);
    let (st, ov) = req_json(
        Method::POST,
        &format!("{base}/api/v1/services/web/overrides"),
        Some(API_TOKEN),
        Some(json!({
            "host": "node-docker01",
            "service_id": "web-01",
            "display_name": "Lab Metrics",
            "category": "observability"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ov["display_name"], "Lab Metrics");

    let (st, alt) = req_json(
        Method::POST,
        &format!("{base}/api/v1/services/web/alt-urls/"),
        Some(API_TOKEN),
        Some(json!({
            "web_service_id": "web-01",
            "label": "LAN",
            "url": "https://192.0.2.10:3000"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let alt_id = alt["id"].as_str().unwrap().to_owned();

    let (st, svcs) = req_json(
        Method::GET,
        &format!("{base}/api/v1/services/web"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(svcs["services"][0]["name"], "Lab Metrics");
    assert_eq!(svcs["services"][0]["alt_urls"].as_array().unwrap().len(), 1);

    let (st, cats) = req_json(
        Method::GET,
        &format!("{base}/api/v1/services/web/categories"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        cats["categories"]
            .as_array()
            .unwrap()
            .contains(&json!("observability"))
    );

    let (st, synced) = req_json(
        Method::POST,
        &format!("{base}/api/v1/services/web/sync"),
        Some(API_TOKEN),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(synced["synced"], true);

    let (st, _) = req_json(
        Method::DELETE,
        &format!("{base}/api/v1/services/web/alt-urls/{alt_id}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // 6. /api/v2/assets/{id} + iOS sysop sub-routes
    let (st, detail) = req_json(
        Method::GET,
        &format!("{base}/api/v2/assets/node-docker01"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["asset_id"], "node-docker01");

    for sub in [
        "processes",
        "services",
        "disks",
        "network",
        "packages",
        "packages/upgradable",
        "cron",
        "users",
    ] {
        let (st, body) = req_json(
            Method::GET,
            &format!("{base}/api/v2/assets/node-docker01/{sub}"),
            Some(API_TOKEN),
            None,
        )
        .await;
        // The device has no agent connection: an empty list would look like an answer.
        assert_eq!(st, StatusCode::CONFLICT, "sub-route {sub}");
        assert_eq!(body["error"], "docker01 is not connected.", "{sub}");
    }

    let (st_bad_pid, _) = req_json(
        Method::POST,
        &format!("{base}/api/v2/assets/node-docker01/processes/kill"),
        Some(API_TOKEN),
        Some(json!({ "pid": 1, "signal": "kill" })),
    )
    .await;
    assert_eq!(st_bad_pid, StatusCode::BAD_REQUEST);
    let (st_no_name, _) = req_json(
        Method::POST,
        &format!("{base}/api/v2/assets/node-docker01/processes/kill"),
        Some(API_TOKEN),
        Some(json!({ "pid": 4242 })),
    )
    .await;
    assert_eq!(st_no_name, StatusCode::BAD_REQUEST);

    // 7. /api/v2/updates/plans/{id} approve/execute/cancel
    let (st, created_plan) = req_json(
        Method::POST,
        &format!("{base}/api/v2/updates/plans"),
        Some(API_TOKEN),
        Some(json!({
            "name": "Nightly patches",
            "targets": ["node-docker01"],
            "scopes": ["os_packages"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let plan_id = created_plan["id"].as_str().unwrap().to_owned();

    let (st, approved) = req_json(
        Method::POST,
        &format!("{base}/api/v2/updates/plans/{plan_id}/approve"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(approved["status"], "approved");

    let (st, refused) = req_json(
        Method::POST,
        &format!("{base}/api/v2/updates/plans/{plan_id}/execute"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{refused}");

    let (st, cancelled) = req_json(
        Method::POST,
        &format!("{base}/api/v2/updates/plans/{plan_id}/cancel"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cancelled["status"], "cancelled");
}

/// Risk: `PushRelayForwarder` fails strict PQ HTTPS delivery or misses 410 unregistered handling.
#[tokio::test]
async fn push_relay_forwarder_delivers_over_pq_https_and_detects_410() {
    let pki = shared_test_pki();
    let ca_pem = std::str::from_utf8(pki.ca_pem()).expect("utf8 ca pem");
    let server_certs = pki.server_certs();
    let server_key = pki.server_key();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Router::new().route(
        "/v1/push",
        post(|Json(payload): Json<Value>| async move {
            let id = payload["registration_id"].as_str().unwrap_or("");
            if id.starts_with("GONE") {
                (StatusCode::GONE, Json(json!({ "error": "unregistered" })))
            } else {
                (StatusCode::OK, Json(json!({ "ok": true })))
            }
        }),
    );
    let (tx, rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let _ = serve_pq_tls(listener, app, server_certs, server_key, true, async {
            let _ = rx.await;
        })
        .await;
    });

    let forwarder = Arc::new(
        PushRelayForwarder::new(&format!("https://{addr}"), true, Some(ca_pem))
            .expect("build relay forwarder"),
    );

    let payload = json!({ "aps": { "alert": "CPU high" } });
    let push = |registration_id| Push {
        registration_id,
        push_type: PushType::Alert,
        collapse_id: None,
        expires_unix: None,
        payload: &payload,
    };
    let ok = push("AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde");
    let ok = forwarder.send_push(&ok).await;
    assert!(ok.delivered && ok.status_code == Some(200) && !ok.unregistered);

    let gone = push("GONE_EfGhIjKlMnOpQrStUvWxYz0123456789_-abcd");
    let gone = forwarder.send_push(&gone).await;
    assert!(!gone.delivered && gone.status_code == Some(410) && gone.unregistered);

    let _ = tx.send(());
    let _ = server.await;
}
