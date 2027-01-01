//! iOS and Home Assistant parity routes: discovery, CA bundle, pending agent
//! enrollment approval, push relay & Live Activities, Docker v1, web services v1,
//! and `/api/v2/assets/{id}` system-operations sub-routes.

mod assets_v2;
mod device_page;
mod docker;
mod live_activities_pg;
mod live_activity_worker;
pub mod push;
mod push_relay;
mod web_services;

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use labtether_hub_core::TokenRegistry;
use labtether_hub_db::{HubStore, StoredAsset, unix_now};
use labtether_protocol::canonical_enrollment_asset_id;
use serde::{Deserialize, Serialize};

use crate::audit_log::AuditLog;
use crate::devices::Devices;
use crate::http_util::{ApiError, read_json_body, require_bearer};
use crate::notifications::Notifications;
use crate::pg_backing::PgHubRepos;
use crate::routes_connectors::ConnectorsApiState;
use crate::routes_fleet::FleetApiState;
use crate::routes_v2_compat::V2CompatState;
use crate::ws_broker::AgentBroker;

pub use push::{
    DeviceRegisterRequest, DeviceRegisterResponse, LiveActivityRegisterRequest,
    LiveActivityRegisterResponse, Push, PushRelayForwarder, PushRelayOutcome, PushType,
};

pub(super) const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// Pending agent awaiting operator approval via `/api/v1/agents/{approve,reject}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAgentRecord {
    pub asset_id: String,
    pub hostname: String,
    pub platform: String,
    #[serde(default)]
    pub remote_ip: String,
    #[serde(default)]
    pub device_fingerprint: Option<String>,
    #[serde(default)]
    pub identity_verified: bool,
    pub requested_unix: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct AgentDecisionRequest {
    asset_id: String,
}

#[derive(Debug, Clone, Serialize)]
struct AgentDecisionResponse {
    status: String,
    asset_id: String,
    identity_verified: bool,
}

#[derive(Debug, Clone, Serialize)]
struct PendingAgentsEnvelope {
    agents: Vec<PendingAgentRecord>,
}

#[derive(Debug, Clone, Serialize)]
struct DiscoverCandidate {
    kind: String,
    scheme: String,
    hostname: String,
    address: String,
    port: u16,
}

#[derive(Debug, Clone, Serialize)]
struct DiscoverResponse {
    name: String,
    version: String,
    protocol_version: u32,
    tls_enabled: bool,
    strict_pq: bool,
    hub_candidates: Vec<DiscoverCandidate>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    demo_mode: bool,
}

#[derive(Debug, Default)]
struct ParityRecords {
    next_id: u64,
    ca_pem: Option<String>,
    tls_enabled: bool,
    strict_pq: bool,
    demo_mode: bool,
    live_activity_relay_override: Option<Arc<PushRelayForwarder>>,
    pending_agents: BTreeMap<String, PendingAgentRecord>,
    live_activities: BTreeMap<(String, String), push::StoredLiveActivity>,
    web_overrides: BTreeMap<(String, String), web_services::WebServiceOverride>,
    web_alt_urls: BTreeMap<String, web_services::WebServiceAltUrl>,
}

impl ParityRecords {
    fn next_id(&mut self, prefix: &str) -> String {
        self.next_id = self.next_id.saturating_add(1);
        format!("{prefix}_{}", self.next_id)
    }
}

/// Shared state backing [`parity_router`].
#[derive(Clone)]
pub struct ParityApiState {
    api_tokens: Arc<TokenRegistry>,
    store: Arc<dyn HubStore>,
    pg: Option<Arc<PgHubRepos>>,
    connectors: ConnectorsApiState,
    v2_compat: V2CompatState,
    devices: Devices,
    audit: AuditLog,
    package_changes: device_page::PackageChanges,
    push_relay: Option<Arc<PushRelayForwarder>>,
    notifications: Option<Notifications>,
    /// Knows the maintenance windows that block updates.
    fleet: FleetApiState,
    inner: Arc<RwLock<ParityRecords>>,
}

impl ParityApiState {
    pub fn new(
        api_tokens: Arc<TokenRegistry>,
        store: Arc<dyn HubStore>,
        agents: Arc<AgentBroker>,
        connectors: ConnectorsApiState,
        v2_compat: V2CompatState,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        let records = ParityRecords {
            tls_enabled,
            strict_pq,
            ..ParityRecords::default()
        };
        let push_relay = push::PushRelayForwarder::from_env().map(Arc::new);
        Self {
            api_tokens,
            devices: Devices::new(agents, Arc::clone(&store)),
            audit: AuditLog::default(),
            package_changes: device_page::PackageChanges::default(),
            store,
            pg: None,
            connectors,
            v2_compat,
            push_relay,
            notifications: None,
            fleet: FleetApiState::default(),
            inner: Arc::new(RwLock::new(records)),
        }
    }

    /// Shares the Hub's PostgreSQL repositories for persisting Live Activities.
    pub fn with_pg(mut self, pg: Option<Arc<PgHubRepos>>) -> Self {
        self.pg = pg;
        self
    }

    /// Shares the Hub's device dispatcher (including demo fixtures when enabled).
    pub fn with_devices(mut self, devices: Devices) -> Self {
        self.devices = devices;
        self
    }

    /// Writes device commands to the Hub's shared audit log.
    pub fn with_audit(mut self, audit: AuditLog) -> Self {
        self.audit = audit;
        self
    }

    /// Keeps packages as they are while a maintenance window blocks updates.
    pub fn with_fleet(mut self, fleet: FleetApiState) -> Self {
        self.fleet = fleet;
        self
    }

    /// Marks this Hub as running in read-only demo mode for `/api/v1/discover`.
    pub fn set_demo_mode(&self, enabled: bool) {
        self.write_records(|r| r.demo_mode = enabled);
    }

    /// Overrides the Live Activity push relay forwarder (used by integration tests).
    pub fn set_live_activity_relay(&self, relay: Option<Arc<PushRelayForwarder>>) {
        self.write_records(|r| r.live_activity_relay_override = relay);
    }

    /// Where phones sign up for push messages.
    pub(crate) fn with_notifications(mut self, notifications: Notifications) -> Self {
        self.notifications = Some(notifications);
        self
    }

    pub fn set_ca_pem(&self, pem: Option<String>) {
        self.write_records(|r| {
            r.ca_pem = pem.filter(|p| !p.trim().is_empty());
        });
    }

    pub fn push_relay(&self) -> Option<&Arc<PushRelayForwarder>> {
        self.push_relay.as_ref()
    }

    /// Drops what belongs to a removed device. `services` are the web services that ran on it.
    pub(crate) fn forget_device(&self, device: &str, services: &[String]) {
        self.package_changes.forget(device);
        self.write_records(|records| {
            records.pending_agents.remove(device);
            records.web_overrides.retain(|(host, _), _| host != device);
            let urls = &mut records.web_alt_urls;
            urls.retain(|_, url| !services.contains(&url.web_service_id));
        });
    }

    pub fn register_pending_agent(&self, agent: PendingAgentRecord) {
        let key = canonical_enrollment_asset_id(&agent.asset_id);
        if key.is_empty() {
            return;
        }
        self.write_records(|r| {
            let mut normalized = agent;
            normalized.asset_id = key.clone();
            r.pending_agents.insert(key, normalized);
        });
    }

    pub fn live_activity_count(&self) -> usize {
        self.read_records(|r| r.live_activities.len())
    }

    /// Prunes expired Live Activity registrations (older than their 12h TTL).
    pub fn prune_expired_live_activities(&self, now_unix: i64) -> usize {
        self.write_records(|r| {
            let before = r.live_activities.len();
            r.live_activities
                .retain(|_, item| item.expires_unix > now_unix);
            before.saturating_sub(r.live_activities.len())
        })
    }

    fn read_records<T>(&self, f: impl FnOnce(&ParityRecords) -> T) -> T {
        f(&self.inner.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn write_records<T>(&self, f: impl FnOnce(&mut ParityRecords) -> T) -> T {
        f(&mut self.inner.write().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Mounts all iOS and Home Assistant parity routes.
pub fn parity_router(state: ParityApiState) -> Router {
    Router::new()
        .route("/api/v1/discover", get(discover))
        .route("/api/v1/ca", get(get_ca_cert))
        .route("/api/v1/ca.crt", get(get_ca_cert))
        .route(
            "/api/v1/devices/register",
            post(push::register_device).delete(push::deregister_device),
        )
        .route(
            "/live-activities/incidents/{id}/activities/{activity_id}",
            put(push::register_live_activity).delete(push::deregister_live_activity),
        )
        .route(
            "/api/v1/agents/pending",
            get(list_pending_agents).post(submit_pending_agent),
        )
        .route("/api/v1/agents/approve", post(approve_pending_agent))
        .route("/api/v1/agents/reject", post(reject_pending_agent))
        .route("/api/v1/docker/hosts", get(docker::list_docker_hosts))
        .route(
            "/api/v1/docker/hosts/{id}/containers",
            get(docker::list_docker_host_containers),
        )
        .route(
            "/api/v1/docker/hosts/{id}/stacks",
            get(docker::list_docker_host_stacks),
        )
        .route("/api/v1/docker/stacks", get(docker::list_docker_stacks))
        .route(
            "/api/v1/docker/containers/{id}/{action}",
            post(docker::docker_container_lifecycle),
        )
        .route("/api/v1/services/web", get(web_services::list_web_services))
        .route(
            "/api/v1/services/web/categories",
            get(web_services::list_web_service_categories),
        )
        .route(
            "/api/v1/services/web/overrides",
            post(web_services::upsert_web_service_override)
                .delete(web_services::delete_web_service_override),
        )
        .route(
            "/api/v1/services/web/sync",
            post(web_services::sync_web_services),
        )
        .route(
            "/api/v1/services/web/alt-urls",
            get(web_services::list_web_service_alt_urls)
                .post(web_services::create_web_service_alt_url),
        )
        .route(
            "/api/v1/services/web/alt-urls/",
            get(web_services::list_web_service_alt_urls)
                .post(web_services::create_web_service_alt_url),
        )
        .route(
            "/api/v1/services/web/alt-urls/{id}",
            delete(web_services::delete_web_service_alt_url),
        )
        .route("/api/v2/assets/{id}", get(assets_v2::get_asset_detail))
        .route(
            "/api/v2/assets/{id}/processes",
            get(assets_v2::list_asset_processes),
        )
        .route(
            "/api/v2/assets/{id}/processes/kill",
            post(assets_v2::kill_asset_process),
        )
        .route(
            "/api/v2/assets/{id}/services",
            get(assets_v2::list_asset_services),
        )
        .route(
            "/api/v2/assets/{id}/services/{name}/{action}",
            post(assets_v2::asset_service_action),
        )
        .route(
            "/api/v2/assets/{id}/disks",
            get(assets_v2::list_asset_disks),
        )
        .route(
            "/api/v2/assets/{id}/network",
            get(assets_v2::list_asset_network),
        )
        .route(
            "/api/v2/assets/{id}/packages",
            get(assets_v2::list_asset_packages),
        )
        .route(
            "/api/v2/assets/{id}/packages/upgradable",
            get(assets_v2::list_asset_upgradable_packages),
        )
        .route(
            "/api/v2/assets/{id}/packages/{action}",
            post(assets_v2::asset_package_action),
        )
        .route("/api/v2/assets/{id}/cron", get(assets_v2::list_asset_cron))
        .route(
            "/api/v2/assets/{id}/users",
            get(assets_v2::list_asset_users),
        )
        .merge(device_page::routes())
        .with_state(state)
}

async fn discover(State(state): State<ParityApiState>) -> Json<DiscoverResponse> {
    let (tls_enabled, strict_pq, demo_mode) =
        state.read_records(|r| (r.tls_enabled, r.strict_pq, r.demo_mode));
    Json(DiscoverResponse {
        name: "LabTether Hub".to_owned(),
        version: crate::VERSION.to_owned(),
        protocol_version: 3,
        tls_enabled,
        strict_pq,
        hub_candidates: Vec::new(),
        demo_mode,
    })
}

async fn get_ca_cert(State(state): State<ParityApiState>) -> Response {
    let ca_pem = state.read_records(|r| r.ca_pem.clone());
    match ca_pem {
        Some(pem) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/x-pem-file")],
            pem,
        )
            .into_response(),
        None => ApiError::not_found("hub CA certificate is not configured").into_response(),
    }
}

async fn list_pending_agents(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
) -> Result<Json<PendingAgentsEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let agents = state.read_records(|r| r.pending_agents.values().cloned().collect());
    Ok(Json(PendingAgentsEnvelope { agents }))
}

async fn submit_pending_agent(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<PendingAgentRecord>), ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let mut req: PendingAgentRecord = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let canonical = canonical_enrollment_asset_id(&req.asset_id);
    if canonical.is_empty() {
        return Err(ApiError::bad_request("asset_id is required"));
    }
    req.asset_id = canonical.clone();
    if req.hostname.trim().is_empty() {
        req.hostname = canonical.clone();
    }
    if req.requested_unix <= 0 {
        req.requested_unix = unix_now();
    }
    state.write_records(|r| {
        r.pending_agents.insert(canonical, req.clone());
    });
    Ok((StatusCode::CREATED, Json(req)))
}

async fn approve_pending_agent(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<AgentDecisionResponse>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let req: AgentDecisionRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let key = canonical_enrollment_asset_id(&req.asset_id);
    let pending = state
        .write_records(|r| r.pending_agents.remove(&key))
        .ok_or_else(|| ApiError::not_found(format!("pending agent '{key}' not found")))?;

    state
        .store
        .upsert_asset(StoredAsset {
            asset_id: pending.asset_id.clone(),
            name: pending.hostname,
            status: "online".to_owned(),
            platform: pending.platform,
            capabilities: Vec::new(),
            last_seen_unix: unix_now(),
            ..StoredAsset::default()
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;

    Ok(Json(AgentDecisionResponse {
        status: "approved".to_owned(),
        asset_id: pending.asset_id,
        identity_verified: true,
    }))
}

async fn reject_pending_agent(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<AgentDecisionResponse>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let req: AgentDecisionRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let key = canonical_enrollment_asset_id(&req.asset_id);
    let pending = state
        .write_records(|r| r.pending_agents.remove(&key))
        .ok_or_else(|| ApiError::not_found(format!("pending agent '{key}' not found")))?;

    Ok(Json(AgentDecisionResponse {
        status: "rejected".to_owned(),
        asset_id: pending.asset_id,
        identity_verified: pending.identity_verified,
    }))
}
