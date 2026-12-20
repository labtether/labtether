//! Real loopback HTTP integration tests for Home Assistant and WebServiceProbe.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use labtether_connector_integrations::{
    HaApiStatus, HaEntityState, HaError, HomeAssistantClient, HomeAssistantConfig, ProbeConfig,
    ProbeError, WebServiceProbe,
};
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

const TEST_TOKEN: &str = "ha-loopback-test-token";

#[derive(Clone)]
struct MockHaState {
    token: String,
    entities: Arc<Mutex<BTreeMap<String, HaEntityState>>>,
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
}

impl MockHaState {
    fn new(token: &str) -> Self {
        let mut entities = BTreeMap::new();
        entities.insert(
            "switch.desk_lamp".to_owned(),
            HaEntityState {
                entity_id: "switch.desk_lamp".to_owned(),
                state: "off".to_owned(),
                attributes: Map::from_iter([(
                    "friendly_name".to_owned(),
                    Value::String("Desk Lamp".to_owned()),
                )]),
                last_changed: Some("2026-12-20T00:00:00Z".to_owned()),
                last_updated: Some("2026-12-20T00:00:00Z".to_owned()),
            },
        );
        Self {
            token: token.to_owned(),
            entities: Arc::new(Mutex::new(entities)),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        let Some(raw) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
        else {
            return false;
        };
        raw == format!("Bearer {}", self.token)
    }
}

struct LoopbackServer {
    addr: SocketAddr,
    state: MockHaState,
    shutdown: Option<oneshot::Sender<()>>,
}

impl LoopbackServer {
    async fn start() -> Self {
        let state = MockHaState::new(TEST_TOKEN);
        let app = Router::new()
            .route("/api/", get(ha_api_status))
            .route("/api/states", get(ha_list_states))
            .route("/api/states/{entity_id}", get(ha_get_state))
            .route("/api/services/{domain}/{service}", post(ha_call_service))
            .route("/probe/ok", get(probe_ok))
            .route("/probe/large", get(probe_large))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener local addr");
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
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

async fn ha_api_status(
    State(state): State<MockHaState>,
    headers: HeaderMap,
) -> Result<Json<HaApiStatus>, (StatusCode, String)> {
    if !state.authorized(&headers) {
        let echoed = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("missing");
        return Err((StatusCode::UNAUTHORIZED, format!("rejected {echoed}")));
    }
    Ok(Json(HaApiStatus {
        message: "API running.".to_owned(),
    }))
}

async fn ha_list_states(
    State(state): State<MockHaState>,
    headers: HeaderMap,
) -> Result<Json<Vec<HaEntityState>>, StatusCode> {
    if !state.authorized(&headers) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let entities = state.entities.lock().expect("lock entities");
    Ok(Json(entities.values().cloned().collect()))
}

async fn ha_get_state(
    State(state): State<MockHaState>,
    Path(entity_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<HaEntityState>, StatusCode> {
    if !state.authorized(&headers) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let entities = state.entities.lock().expect("lock entities");
    entities
        .get(&entity_id)
        .cloned()
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn ha_call_service(
    State(state): State<MockHaState>,
    Path((domain, service)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Vec<HaEntityState>>, StatusCode> {
    if !state.authorized(&headers) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    state
        .calls
        .lock()
        .expect("lock calls")
        .push((domain.clone(), service.clone(), body.clone()));
    let mut changed = Vec::new();
    if let Some(entity_id) = body.get("entity_id").and_then(Value::as_str) {
        let mut entities = state.entities.lock().expect("lock entities");
        if let Some(entity) = entities.get_mut(entity_id) {
            if domain == "switch" && service == "turn_on" {
                entity.state = "on".to_owned();
            }
            changed.push(entity.clone());
        }
    }
    Ok(Json(changed))
}

async fn probe_ok() -> ([(header::HeaderName, &'static str); 1], &'static str) {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "ok from ha01",
    )
}

async fn probe_large() -> ([(header::HeaderName, &'static str); 1], String) {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "x".repeat(128),
    )
}

/// Risk: Home Assistant REST calls, Bearer auth failures, identifier validation, or
/// token redaction could break against a real HTTP server.
#[tokio::test]
async fn homeassistant_loopback_lifecycle_and_auth_failure() {
    let server = LoopbackServer::start().await;
    let client = HomeAssistantClient::new(HomeAssistantConfig::new(server.base_url(), TEST_TOKEN))
        .expect("build HA client");

    let status = client.api_status().await.expect("api status");
    assert_eq!(status.message, "API running.");

    let states = client.list_states().await.expect("list states");
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].entity_id, "switch.desk_lamp");
    assert_eq!(states[0].state, "off");

    let lamp = client
        .get_state("switch.desk_lamp")
        .await
        .expect("get switch.desk_lamp");
    assert_eq!(lamp.state, "off");

    let payload = json!({ "entity_id": "switch.desk_lamp" });
    let changed = client
        .call_service("switch", "turn_on", Some(&payload))
        .await
        .expect("call switch.turn_on");
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].state, "on");

    let updated = client
        .get_state("switch.desk_lamp")
        .await
        .expect("get updated state");
    assert_eq!(updated.state, "on");

    let recorded = server.state.calls.lock().expect("lock calls").clone();
    assert_eq!(
        recorded,
        vec![("switch".to_owned(), "turn_on".to_owned(), payload)]
    );

    assert!(matches!(
        client.get_state("switch/../secrets").await,
        Err(HaError::InvalidIdentifier { .. })
    ));
    assert!(matches!(
        client.call_service("switch/bad", "turn_on", None).await,
        Err(HaError::InvalidIdentifier { .. })
    ));
    assert!(matches!(
        client.call_service("switch", "turn on", None).await,
        Err(HaError::InvalidIdentifier { .. })
    ));

    let bad_client = HomeAssistantClient::new(HomeAssistantConfig::new(
        server.base_url(),
        "wrong-ha-token",
    ))
    .expect("build bad-token HA client");
    match bad_client.api_status().await {
        Err(HaError::Unauthorized {
            status: 401,
            message,
        }) => {
            assert!(!message.contains("wrong-ha-token"));
            assert!(message.contains("[REDACTED]"));
        }
        other => panic!("expected 401 Unauthorized, got {other:?}"),
    }
}

/// Risk: WebServiceProbe could allow cloud metadata SSRF targets or fail to measure
/// status, latency, and bounded body previews on real loopback HTTP responses.
#[tokio::test]
async fn webservice_probe_ssrf_and_loopback_preview() {
    let server = LoopbackServer::start().await;

    let strict_probe = WebServiceProbe::new(ProbeConfig::default()).expect("default probe");
    assert!(matches!(
        strict_probe.probe("file:///etc/passwd").await,
        Err(ProbeError::SsrfBlocked(_))
    ));
    assert!(matches!(
        strict_probe
            .probe("http://169.254.169.254/latest/meta-data/")
            .await,
        Err(ProbeError::SsrfBlocked(_))
    ));
    assert!(matches!(
        strict_probe
            .probe(&format!("{}/probe/ok", server.base_url()))
            .await,
        Err(ProbeError::SsrfBlocked(_))
    ));

    let local_probe = WebServiceProbe::new(ProbeConfig {
        allow_private: true,
        timeout: Duration::from_secs(5),
        max_body_preview_bytes: 32,
        ca_pem: None,
        strict_pq: false,
    })
    .expect("local probe");

    assert!(matches!(
        local_probe
            .probe("http://169.254.169.254/latest/meta-data/")
            .await,
        Err(ProbeError::SsrfBlocked(_))
    ));

    let ok = local_probe
        .probe(&format!("{}/probe/ok", server.base_url()))
        .await
        .expect("loopback probe ok");
    assert_eq!(ok.status_code, 200);
    assert!(ok.ok);
    assert_eq!(ok.body_preview, "ok from ha01");
    assert!(!ok.body_truncated);
    assert_eq!(
        ok.content_type.as_deref(),
        Some("text/plain; charset=utf-8")
    );
    assert!(ok.latency_ms < 5_000);

    let large = local_probe
        .probe(&format!("{}/probe/large", server.base_url()))
        .await
        .expect("loopback probe large");
    assert_eq!(large.status_code, 200);
    assert!(large.ok);
    assert!(large.body_truncated);
    assert_eq!(large.body_preview.len(), 32);
    assert!(large.body_preview.chars().all(|ch| ch == 'x'));
}
