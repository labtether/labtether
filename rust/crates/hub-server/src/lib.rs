//! Axum HTTP API server and in-process loopback harness for the LabTether Rust hub.

pub mod daemons;
pub mod mcp;
pub mod routes_admin;
pub mod routes_connectors;
pub mod routes_fleet;
pub mod routes_realtime;
pub mod tls;
pub mod ws_broker;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use labtether_client_core::{AlertAckResponse, AlertSummary, HeartbeatAck, HubHealth, NodeSummary};
use labtether_hub_core::{HubEngine, HubError};
use labtether_hub_db::{HubStore, MIGRATIONS, MemoryStore, MigrationError, plan_migrations};
use labtether_pq_crypto::pq_server_config;
use labtether_protocol::HeartbeatData;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_rustls::TlsAcceptor;

pub use mcp::{McpState, mcp_router};
pub use routes_admin::{AdminApiState, admin_router};
pub use routes_connectors::{ConnectorsApiState, connectors_router};
pub use routes_fleet::{FleetApiState, fleet_router};
pub use routes_realtime::{RealtimeApiState, realtime_router};
pub use tls::serve_pq_tls;
use ws_broker::RealtimeEventBus;

/// Plans and records built-in schema migrations during Hub startup.
pub fn apply_builtin_migrations() -> Result<BTreeMap<u32, String>, MigrationError> {
    let mut applied = BTreeMap::new();
    for migration in plan_migrations(MIGRATIONS, &applied)? {
        applied.insert(migration.version, migration.checksum_hex());
    }
    Ok(applied)
}

#[derive(Clone)]
pub struct AppState {
    engine: Arc<HubEngine>,
    store: Arc<dyn HubStore>,
    fleet: FleetApiState,
    admin: AdminApiState,
    connectors: ConnectorsApiState,
    realtime: RealtimeApiState,
    mcp: McpState,
    events: RealtimeEventBus,
    applied_migrations: Arc<BTreeMap<u32, String>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::with_tokens("", "")
    }
}

impl AppState {
    pub fn with_tokens(api_token: &str, agent_token: &str) -> Self {
        Self::with_store(Arc::new(MemoryStore::new()), api_token, agent_token)
    }

    pub fn with_store(store: Arc<dyn HubStore>, api_token: &str, agent_token: &str) -> Self {
        let applied_migrations =
            apply_builtin_migrations().expect("built-in hub migrations must plan cleanly");
        let engine = HubEngine::with_store(Arc::clone(&store));
        if !api_token.is_empty() {
            engine.api_tokens.allow(api_token);
        }
        if !agent_token.is_empty() {
            engine.agent_tokens.allow(agent_token);
        }
        let fleet = FleetApiState::with_store(Arc::clone(&store), api_token);
        let admin = AdminApiState::new(Arc::clone(&store), api_token);
        let connectors = ConnectorsApiState::with_token(api_token);
        let realtime = RealtimeApiState::with_token(api_token);
        let mcp = McpState::new(Arc::clone(&store), api_token);
        let events = RealtimeEventBus::default();
        Self {
            engine: Arc::new(engine),
            store,
            fleet,
            admin,
            connectors,
            realtime,
            mcp,
            events,
            applied_migrations: Arc::new(applied_migrations),
        }
    }

    pub fn engine(&self) -> &Arc<HubEngine> {
        &self.engine
    }

    pub fn store(&self) -> &Arc<dyn HubStore> {
        &self.store
    }

    pub fn fleet(&self) -> &FleetApiState {
        &self.fleet
    }

    pub fn admin(&self) -> &AdminApiState {
        &self.admin
    }

    pub fn connectors(&self) -> &ConnectorsApiState {
        &self.connectors
    }

    pub fn realtime(&self) -> &RealtimeApiState {
        &self.realtime
    }

    pub fn mcp(&self) -> &McpState {
        &self.mcp
    }

    pub fn events(&self) -> &RealtimeEventBus {
        &self.events
    }

    pub fn applied_migrations(&self) -> &BTreeMap<u32, String> {
        &self.applied_migrations
    }

    pub fn revoke_agent_token(&self, token: &str) {
        self.engine.agent_tokens.revoke(token);
    }
}

pub fn router(state: AppState) -> Router {
    let fleet = state.fleet.clone();
    let admin = state.admin.clone();
    let connectors = state.connectors.clone();
    let realtime = state.realtime.clone();
    let mcp = state.mcp.clone();
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/v2/nodes", get(list_nodes))
        .route("/api/v2/alerts", get(list_alerts))
        .route("/api/v2/alerts/{asset_id}/ack", post(ack_alert))
        .route("/api/v2/agents/heartbeat", post(post_heartbeat))
        .with_state(state)
        .merge(fleet_router(fleet))
        .merge(admin_router(admin))
        .merge(connectors_router(connectors))
        .merge(realtime_router(realtime))
        .merge(mcp_router(mcp))
}

async fn healthz() -> Json<HubHealth> {
    Json(HubHealth {
        status: "ok".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    })
}

async fn list_nodes(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<NodeSummary>>, StatusCode> {
    let token = bearer_token(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let assets = state
        .engine
        .list_assets(token)
        .await
        .map_err(map_hub_error)?;
    let nodes = assets
        .into_iter()
        .map(|asset| NodeSummary {
            asset_id: asset.asset_id,
            name: asset.name,
            status: asset.status,
            platform: asset.platform,
            capabilities: asset.capabilities,
            last_seen_unix: asset.last_seen_unix,
        })
        .collect();
    Ok(Json(nodes))
}

async fn list_alerts(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AlertSummary>>, StatusCode> {
    let token = bearer_token(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let alerts = state
        .engine
        .list_alerts(token)
        .await
        .map_err(map_hub_error)?;
    let summaries = alerts
        .into_iter()
        .map(|alert| AlertSummary {
            asset_id: alert.asset_id,
            asset_name: alert.asset_name,
            summary: alert.summary,
            active: alert.active,
            acknowledged: alert.acknowledged,
            updated_unix: alert.updated_unix,
        })
        .collect();
    Ok(Json(summaries))
}

async fn ack_alert(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AlertAckResponse>, StatusCode> {
    let token = bearer_token(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let acked = state
        .engine
        .acknowledge_alert(token, &asset_id)
        .await
        .map_err(map_hub_error)?;
    Ok(Json(AlertAckResponse {
        asset_id: acked.asset_id,
        acknowledged: acked.acknowledged,
    }))
}

async fn post_heartbeat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(heartbeat): Json<HeartbeatData>,
) -> Result<Json<HeartbeatAck>, StatusCode> {
    let token = bearer_token(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let outcome = state
        .engine
        .ingest_heartbeat(token, &heartbeat)
        .await
        .map_err(map_hub_error)?;
    Ok(Json(HeartbeatAck {
        asset_id: outcome.asset_id,
        accepted: true,
        status: outcome.status,
    }))
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(http::header::AUTHORIZATION)?.to_str().ok()?;
    raw.strip_prefix("Bearer ").filter(|s| !s.is_empty())
}

fn map_hub_error(err: HubError) -> StatusCode {
    match err {
        HubError::Unauthorized => StatusCode::UNAUTHORIZED,
        HubError::InvalidAsset => StatusCode::BAD_REQUEST,
        HubError::NotFound(_) => StatusCode::NOT_FOUND,
        HubError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// Ephemeral in-process Hub server for real HTTP/protocol integration tests with zero mocks.
pub struct TestHub {
    pub addr: SocketAddr,
    pub state: AppState,
    tls: bool,
    shutdown: Option<oneshot::Sender<()>>,
}

impl TestHub {
    pub async fn start(api_token: &str, agent_token: &str) -> Self {
        Self::start_with_store(Arc::new(MemoryStore::new()), api_token, agent_token).await
    }

    pub async fn start_with_store(
        store: Arc<dyn HubStore>,
        api_token: &str,
        agent_token: &str,
    ) -> Self {
        let state = AppState::with_store(store, api_token, agent_token);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral loopback port");
        let addr = listener.local_addr().expect("local addr");
        let app = router(state.clone());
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
            tls: false,
            shutdown: Some(tx),
        }
    }

    pub async fn start_pq_tls_with_certs(
        store: Arc<dyn HubStore>,
        api_token: &str,
        agent_token: &str,
        certs: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        strict_pq: bool,
    ) -> Self {
        let server_config =
            pq_server_config(certs, key, strict_pq).expect("build post-quantum TLS server config");
        let acceptor = TlsAcceptor::from(Arc::new(server_config));
        let state = AppState::with_store(store, api_token, agent_token);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral loopback port");
        let addr = listener.local_addr().expect("local addr");
        let app = router(state.clone());
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            tls::serve_pq_tls_with_acceptor(listener, app, acceptor, async {
                let _ = rx.await;
            })
            .await;
        });
        Self {
            addr,
            state,
            tls: true,
            shutdown: Some(tx),
        }
    }

    pub fn base_url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        format!("{scheme}://{}", self.addr)
    }
}

impl Drop for TestHub {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}
