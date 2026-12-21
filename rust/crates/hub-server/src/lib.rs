//! Axum HTTP API server and in-process loopback harness for the LabTether Rust hub.

pub mod daemons;
pub mod healthcheck;
pub mod http_util;
pub mod mcp;
pub mod pg_backing;
pub mod routes_admin;
pub mod routes_auth;
pub mod routes_connectors;
pub mod routes_fleet;
pub mod routes_ops_control;
pub mod routes_parity;
pub mod routes_realtime;
pub mod routes_v2_compat;
pub mod routes_ws;
mod test_hub;
pub mod tls;
pub mod ws_broker;

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use labtether_client_core::{AlertAckResponse, AlertSummary, HeartbeatAck, HubHealth, NodeSummary};
use labtether_hub_core::alerting::AlertingEngine;
use labtether_hub_core::automation::{CommandPolicy, JobQueue, ScheduleManager};
use labtether_hub_core::groups::GroupManager;
use labtether_hub_core::operations::{PowerController, RuntimeSettingsStore, UpdatePlanner};
use labtether_hub_core::telemetry::{SyntheticRegistry, TelemetryStore};
use labtether_hub_core::{HubEngine, HubError, TokenRegistry};
use labtether_hub_db::{
    HubStore, MIGRATIONS, MemoryStore, MigrationError, PostgresStore, plan_migrations,
};
use labtether_protocol::HeartbeatData;
use tokio::sync::RwLock as AsyncRwLock;

use daemons::collector::CollectorSupervisor;
pub use healthcheck::{
    HealthcheckConfig, HealthcheckReport, parse_healthcheck_args, run_healthcheck,
};
pub use mcp::{McpState, mcp_router};
pub use pg_backing::{PgDomainSummary, PgHubRepos};
pub use routes_admin::{AdminApiState, admin_router};
pub use routes_auth::{AuthApiState, auth_router};
pub use routes_connectors::{ConnectorsApiState, connectors_router};
pub use routes_fleet::{FleetApiState, fleet_router};
pub use routes_ops_control::{OpsControlState, ops_control_router};
pub use routes_parity::{ParityApiState, parity_router};
pub use routes_realtime::{RealtimeApiState, realtime_router};
pub use routes_v2_compat::{SecurityPostureResponse, V2CompatState, v2_compat_router};
pub use routes_ws::{WsApiState, ws_router};
pub use test_hub::TestHub;
pub use tls::{TlsServeLimits, serve_pq_tls, serve_pq_tls_with_limits};
use ws_broker::{AgentBroker, RealtimeEventBus, RemoteViewTicketStore, TerminalSessionBroker};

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
    api_tokens: Arc<TokenRegistry>,
    agent_tokens: Arc<TokenRegistry>,
    engine: Arc<HubEngine>,
    store: Arc<dyn HubStore>,
    pg: Option<Arc<PgHubRepos>>,
    alerting: Arc<RwLock<AlertingEngine>>,
    groups: Arc<RwLock<GroupManager>>,
    schedules: Arc<AsyncRwLock<ScheduleManager>>,
    jobs: Arc<AsyncRwLock<JobQueue>>,
    telemetry: Arc<RwLock<TelemetryStore>>,
    synthetics: Arc<RwLock<SyntheticRegistry>>,
    collector: CollectorSupervisor,
    fleet: FleetApiState,
    admin: AdminApiState,
    auth: AuthApiState,
    connectors: ConnectorsApiState,
    realtime: RealtimeApiState,
    ops_control: OpsControlState,
    v2_compat: V2CompatState,
    ws: WsApiState,
    mcp: McpState,
    parity: ParityApiState,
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
        Self::with_store_and_tls(store, api_token, agent_token, true, true)
    }

    pub fn with_store_and_tls(
        store: Arc<dyn HubStore>,
        api_token: &str,
        agent_token: &str,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        Self::build(store, None, api_token, agent_token, tls_enabled, strict_pq)
    }

    /// Constructs Hub state backed by a migrated [`PostgresStore`] and shared [`PgHubRepos`].
    pub fn with_postgres(
        pg_store: Arc<PostgresStore>,
        api_token: &str,
        agent_token: &str,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        let repos = Arc::new(PgHubRepos::from_store(&pg_store));
        let store: Arc<dyn HubStore> = pg_store;
        Self::build(
            store,
            Some(repos),
            api_token,
            agent_token,
            tls_enabled,
            strict_pq,
        )
    }

    fn build(
        store: Arc<dyn HubStore>,
        pg: Option<Arc<PgHubRepos>>,
        api_token: &str,
        agent_token: &str,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        let applied_migrations =
            apply_builtin_migrations().expect("built-in hub migrations must plan cleanly");
        let api_tokens = Arc::new(TokenRegistry::default());
        let agent_tokens = Arc::new(TokenRegistry::default());
        if !api_token.is_empty() {
            api_tokens.allow(api_token);
        }
        if !agent_token.is_empty() {
            agent_tokens.allow(agent_token);
        }

        let engine = HubEngine::with_store_and_tokens(
            Arc::clone(&store),
            Arc::clone(&api_tokens),
            Arc::clone(&agent_tokens),
        );
        let alerting = Arc::new(RwLock::new(AlertingEngine::new()));
        let groups = Arc::new(RwLock::new(GroupManager::new()));
        let schedules = Arc::new(AsyncRwLock::new(ScheduleManager::new(
            CommandPolicy::default(),
        )));
        let jobs = Arc::new(AsyncRwLock::new(JobQueue::default()));
        let telemetry = Arc::new(RwLock::new(TelemetryStore::default()));
        let synthetics = Arc::new(RwLock::new(SyntheticRegistry::default()));
        let collector = CollectorSupervisor::new(Arc::clone(&store), Arc::clone(&telemetry))
            .with_synthetics(Arc::clone(&synthetics));

        let events = RealtimeEventBus::default();
        let agents = Arc::new(AgentBroker::new(Arc::new(events.clone())));
        let terminals = Arc::new(TerminalSessionBroker::default());
        let tickets = Arc::new(RemoteViewTicketStore::default());

        let fleet =
            FleetApiState::with_store_and_tokens(Some(Arc::clone(&store)), Arc::clone(&api_tokens))
                .with_pg(pg.clone())
                .with_live_managers(Arc::clone(&groups), Arc::clone(&schedules));
        let admin = AdminApiState::new(Arc::clone(&store), api_token).with_tokens_and_pg(
            Arc::clone(&api_tokens),
            pg.clone(),
            Arc::clone(&alerting),
        );
        let auth = AuthApiState::with_components(
            Arc::clone(&api_tokens),
            Arc::new(RwLock::new(labtether_hub_core::auth::AuthService::new())),
            Arc::new(RwLock::new(
                labtether_hub_core::secrets::EnrollmentManager::new(),
            )),
        )
        .with_pg(pg.clone());
        let connectors =
            ConnectorsApiState::with_tokens(Arc::clone(&api_tokens)).with_pg(pg.clone());
        let realtime = RealtimeApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&agents),
            Arc::clone(&terminals),
            tickets,
        );
        let ops_control = OpsControlState::new(
            Arc::clone(&api_tokens),
            Arc::new(RwLock::new(PowerController::default())),
            Arc::new(RwLock::new(RuntimeSettingsStore::default())),
            Arc::new(RwLock::new(UpdatePlanner::default())),
            Arc::clone(&groups),
            Arc::clone(&agents),
        )
        .with_pg(pg.clone());
        let v2_compat = V2CompatState::with_tokens_and_tls_posture(
            Arc::clone(&api_tokens),
            tls_enabled,
            strict_pq,
        )
        .with_pg(pg.clone());
        let ws = WsApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&agent_tokens),
            Arc::clone(&agents),
            terminals,
            events.clone(),
            Arc::clone(&store),
        );
        let mcp = McpState::new(Arc::clone(&store), api_token);
        let parity = ParityApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&store),
            agents,
            connectors.clone(),
            v2_compat.clone(),
            tls_enabled,
            strict_pq,
        );

        Self {
            api_tokens,
            agent_tokens,
            engine: Arc::new(engine),
            store,
            pg,
            alerting,
            groups,
            schedules,
            jobs,
            telemetry,
            synthetics,
            collector,
            fleet,
            admin,
            auth,
            connectors,
            realtime,
            ops_control,
            v2_compat,
            ws,
            mcp,
            parity,
            events,
            applied_migrations: Arc::new(applied_migrations),
        }
    }

    /// Hydrates all sub-routers and shared domain managers from PostgreSQL on startup.
    pub async fn hydrate_from_postgres(&self) -> Result<PgDomainSummary, String> {
        let Some(pg) = &self.pg else {
            return Ok(PgDomainSummary::default());
        };
        self.fleet.hydrate_from_pg().await?;
        self.admin.hydrate_from_pg().await?;
        self.auth.hydrate_from_pg().await?;
        self.connectors.hydrate_from_pg().await?;
        self.ops_control.hydrate_from_pg().await?;
        self.v2_compat.hydrate_from_pg().await?;
        pg.load_domain_summary().await
    }

    pub fn api_tokens(&self) -> &Arc<TokenRegistry> {
        &self.api_tokens
    }

    pub fn agent_tokens(&self) -> &Arc<TokenRegistry> {
        &self.agent_tokens
    }

    pub fn engine(&self) -> &Arc<HubEngine> {
        &self.engine
    }

    pub fn store(&self) -> &Arc<dyn HubStore> {
        &self.store
    }

    pub fn pg_repos(&self) -> Option<&Arc<PgHubRepos>> {
        self.pg.as_ref()
    }

    pub fn alerting(&self) -> &Arc<RwLock<AlertingEngine>> {
        &self.alerting
    }

    pub fn groups(&self) -> &Arc<RwLock<GroupManager>> {
        &self.groups
    }

    pub fn schedules(&self) -> &Arc<AsyncRwLock<ScheduleManager>> {
        &self.schedules
    }

    pub fn jobs(&self) -> &Arc<AsyncRwLock<JobQueue>> {
        &self.jobs
    }

    pub fn telemetry(&self) -> &Arc<RwLock<TelemetryStore>> {
        &self.telemetry
    }

    pub fn synthetics(&self) -> &Arc<RwLock<SyntheticRegistry>> {
        &self.synthetics
    }

    pub fn collector(&self) -> &CollectorSupervisor {
        &self.collector
    }

    pub fn fleet(&self) -> &FleetApiState {
        &self.fleet
    }

    pub fn admin(&self) -> &AdminApiState {
        &self.admin
    }

    pub fn auth(&self) -> &AuthApiState {
        &self.auth
    }

    pub fn connectors(&self) -> &ConnectorsApiState {
        &self.connectors
    }

    pub fn realtime(&self) -> &RealtimeApiState {
        &self.realtime
    }

    pub fn ops_control(&self) -> &OpsControlState {
        &self.ops_control
    }

    pub fn v2_compat(&self) -> &V2CompatState {
        &self.v2_compat
    }

    pub fn ws(&self) -> &WsApiState {
        &self.ws
    }

    pub fn mcp(&self) -> &McpState {
        &self.mcp
    }

    pub fn parity(&self) -> &ParityApiState {
        &self.parity
    }

    pub fn events(&self) -> &RealtimeEventBus {
        &self.events
    }

    pub fn applied_migrations(&self) -> &BTreeMap<u32, String> {
        &self.applied_migrations
    }

    /// Revokes an agent bearer token across both HTTP heartbeats and `/api/v2/agents/ws`.
    pub fn revoke_agent_token(&self, token: &str) {
        self.agent_tokens.revoke(token);
    }
}

pub fn router(state: AppState) -> Router {
    let fleet = state.fleet.clone();
    let admin = state.admin.clone();
    let auth = state.auth.clone();
    let connectors = state.connectors.clone();
    let realtime = state.realtime.clone();
    let ops_control = state.ops_control.clone();
    let v2_compat = state.v2_compat.clone();
    let ws = state.ws.clone();
    let mcp = state.mcp.clone();
    let parity = state.parity.clone();
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/v2/nodes", get(list_nodes))
        .route("/api/v2/alerts", get(list_alerts))
        .route("/api/v2/alerts/{asset_id}/ack", post(ack_alert))
        .route("/api/v2/agents/heartbeat", post(post_heartbeat))
        .with_state(state)
        .merge(fleet_router(fleet))
        .merge(admin_router(admin))
        .merge(auth_router(auth))
        .merge(connectors_router(connectors))
        .merge(realtime_router(realtime))
        .merge(ops_control_router(ops_control))
        .merge(v2_compat_router(v2_compat))
        .merge(ws_router(ws))
        .merge(mcp_router(mcp))
        .merge(parity_router(parity))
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
    let token = http_util::extract_bearer(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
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
    let token = http_util::extract_bearer(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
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
    let token = http_util::extract_bearer(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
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
    let token = http_util::extract_bearer(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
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

fn map_hub_error(err: HubError) -> StatusCode {
    match err {
        HubError::Unauthorized => StatusCode::UNAUTHORIZED,
        HubError::InvalidAsset => StatusCode::BAD_REQUEST,
        HubError::NotFound(_) => StatusCode::NOT_FOUND,
        HubError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}
