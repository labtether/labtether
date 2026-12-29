//! Authenticated connector API sub-router for Proxmox VE, Docker, Portainer,
//! TrueNAS, Proxmox Backup Server, Home Assistant, and SSRF-safe web probes.

mod containers;
mod docker;
mod docker_hosts;
mod docker_registries;
mod errors;
mod handlers;
mod models;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, RwLock};

use axum::Router;
use axum::http::HeaderMap;
use axum::routing::{delete, get, post, put};
use labtether_connector_docker::{DockerClient, PortainerClient};
use labtether_connector_integrations::{HomeAssistantClient, ProbeConfig, WebServiceProbe};
use labtether_connector_proxmox::ProxmoxClient;
use labtether_connector_storage::{PbsClient, TrueNasClient};
use labtether_hub_core::TokenRegistry;

use crate::Connections;
use crate::audit_log::AuditLog;
use crate::demo::infra_data::DemoConnectorsData;
use crate::http_util;
use crate::pg_backing::PgHubRepos;

use docker_hosts::DockerHosts;
use docker_registries::DockerRegistries;
use errors::ApiError;
use handlers::{
    docker_container_action, docker_containers, homeassistant_states, list_connectors,
    pbs_datastores, probe_service, proxmox_node_guests, proxmox_nodes, truenas_pools,
};
use models::{normalize_registration, sanitize_summary_url};

pub(super) use crate::http_util::read_json_body;
pub(crate) use containers::{LiveContainer, LiveContainers, list_error as docker_host_error};
pub use models::{
    ConnectorKind, ConnectorSummary, DockerActionResponse, ErrorBody, ProbeRequest,
    ProxmoxGuestSummary,
};

pub(super) const MAX_REQUEST_BYTES: usize = 64 * 1024;

pub(super) struct Registered<T> {
    pub(super) name: String,
    pub(super) client: T,
}

pub(super) struct ConnectorRegistry {
    pub(super) proxmox: BTreeMap<String, Registered<ProxmoxClient>>,
    pub(super) docker: BTreeMap<String, Registered<DockerClient>>,
    pub(super) portainer: BTreeMap<String, Registered<PortainerClient>>,
    pub(super) truenas: BTreeMap<String, Registered<TrueNasClient>>,
    pub(super) pbs: BTreeMap<String, Registered<PbsClient>>,
    pub(super) home_assistant: BTreeMap<String, Registered<HomeAssistantClient>>,
    pub(super) probe: Option<WebServiceProbe>,
}

impl Default for ConnectorRegistry {
    fn default() -> Self {
        Self {
            proxmox: BTreeMap::new(),
            docker: BTreeMap::new(),
            portainer: BTreeMap::new(),
            truenas: BTreeMap::new(),
            pbs: BTreeMap::new(),
            home_assistant: BTreeMap::new(),
            probe: WebServiceProbe::new(ProbeConfig::default()).ok(),
        }
    }
}

/// Thread-safe state backing [`connectors_router`].
#[derive(Clone, Default)]
pub struct ConnectorsApiState {
    api_tokens: Arc<TokenRegistry>,
    pg: Option<Arc<PgHubRepos>>,
    audit: AuditLog,
    inner: Arc<RwLock<ConnectorRegistry>>,
    hosts: DockerHosts,
    registries: DockerRegistries,
    connections: Option<Connections>,
    changes: docker::ContainerChanges,
    swaps: docker::PendingSwaps,
    demo: Arc<RwLock<Option<Arc<DemoConnectorsData>>>>,
}

impl fmt::Debug for ConnectorsApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectorsApiState")
            .field("connectors", &self.list_configured_connectors())
            .finish()
    }
}

impl ConnectorsApiState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_token(api_token: &str) -> Self {
        let state = Self::new();
        if !api_token.is_empty() {
            state.allow_token(api_token);
        }
        state
    }

    pub fn with_tokens(api_tokens: Arc<TokenRegistry>) -> Self {
        Self {
            api_tokens,
            pg: None,
            audit: AuditLog::default(),
            inner: Arc::new(RwLock::new(ConnectorRegistry::default())),
            hosts: DockerHosts::default(),
            registries: DockerRegistries::default(),
            connections: None,
            changes: docker::ContainerChanges::default(),
            swaps: docker::PendingSwaps::default(),
            demo: Arc::default(),
        }
    }

    pub(crate) fn set_demo_data(&self, data: DemoConnectorsData) {
        *self
            .demo
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(data));
    }

    pub(super) fn demo_data(&self) -> Option<Arc<DemoConnectorsData>> {
        self.demo
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn with_pg(mut self, pg: Option<Arc<PgHubRepos>>) -> Self {
        self.pg = pg;
        self
    }

    /// Writes container actions to the Hub's shared audit log.
    pub fn with_audit(mut self, audit: AuditLog) -> Self {
        self.audit = audit;
        self
    }

    /// Also lists the containers of the connected Portainer servers.
    pub fn with_connections(mut self, connections: Connections) -> Self {
        self.connections = Some(connections);
        self
    }

    pub fn pg_repos(&self) -> Option<&Arc<PgHubRepos>> {
        self.pg.as_ref()
    }

    /// Connects the Docker hosts that were saved in PostgreSQL.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let _ = pg
            .telemetry_ops
            .list_services()
            .await
            .map_err(|e| format!("hydrate connectors metadata: {e}"))?;
        self.load_docker_hosts().await?;
        self.load_docker_registries().await?;
        self.load_pending_swaps().await
    }

    pub fn allow_token(&self, token: &str) {
        self.api_tokens.allow(token);
    }

    pub fn revoke_token(&self, token: &str) {
        self.api_tokens.revoke(token);
    }

    pub fn register_proxmox(
        &self,
        id: impl Into<String>,
        name: impl Into<String>,
        client: ProxmoxClient,
    ) -> Result<(), String> {
        let (id, name) = normalize_registration(id, name)?;
        self.write_registry(|reg| {
            reg.proxmox.insert(id, Registered { name, client });
        })
    }

    pub fn register_docker(
        &self,
        id: impl Into<String>,
        name: impl Into<String>,
        client: DockerClient,
    ) -> Result<(), String> {
        let (id, name) = normalize_registration(id, name)?;
        self.write_registry(|reg| {
            reg.docker.insert(id, Registered { name, client });
        })
    }

    pub fn register_portainer(
        &self,
        id: impl Into<String>,
        name: impl Into<String>,
        client: PortainerClient,
    ) -> Result<(), String> {
        let (id, name) = normalize_registration(id, name)?;
        self.write_registry(|reg| {
            reg.portainer.insert(id, Registered { name, client });
        })
    }

    pub fn register_truenas(
        &self,
        id: impl Into<String>,
        name: impl Into<String>,
        client: TrueNasClient,
    ) -> Result<(), String> {
        let (id, name) = normalize_registration(id, name)?;
        self.write_registry(|reg| {
            reg.truenas.insert(id, Registered { name, client });
        })
    }

    pub fn register_pbs(
        &self,
        id: impl Into<String>,
        name: impl Into<String>,
        client: PbsClient,
    ) -> Result<(), String> {
        let (id, name) = normalize_registration(id, name)?;
        self.write_registry(|reg| {
            reg.pbs.insert(id, Registered { name, client });
        })
    }

    pub fn register_home_assistant(
        &self,
        id: impl Into<String>,
        name: impl Into<String>,
        client: HomeAssistantClient,
    ) -> Result<(), String> {
        let (id, name) = normalize_registration(id, name)?;
        self.write_registry(|reg| {
            reg.home_assistant.insert(id, Registered { name, client });
        })
    }

    /// Replaces the [`WebServiceProbe`] used by `POST /api/v2/connectors/probe`.
    pub fn set_probe(&self, probe: WebServiceProbe) {
        let _ = self.write_registry(|reg| {
            reg.probe = Some(probe);
        });
    }

    /// Returns non-secret summaries for all configured connectors.
    pub fn list_configured_connectors(&self) -> Vec<ConnectorSummary> {
        if let Some(demo) = self.demo_data() {
            return demo.summaries.clone();
        }
        let reg = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = Vec::with_capacity(
            reg.proxmox.len()
                + reg.docker.len()
                + reg.portainer.len()
                + reg.truenas.len()
                + reg.pbs.len()
                + reg.home_assistant.len(),
        );
        push_summaries(&mut out, ConnectorKind::Proxmox, &reg.proxmox, |c| {
            c.base_url().as_str()
        });
        push_summaries(&mut out, ConnectorKind::Docker, &reg.docker, |c| {
            c.base_url().as_str()
        });
        push_summaries(&mut out, ConnectorKind::Portainer, &reg.portainer, |c| {
            c.base_url().as_str()
        });
        push_summaries(&mut out, ConnectorKind::Truenas, &reg.truenas, |c| {
            c.base_url().as_str()
        });
        push_summaries(&mut out, ConnectorKind::Pbs, &reg.pbs, |c| {
            c.base_url().as_str()
        });
        push_summaries(
            &mut out,
            ConnectorKind::HomeAssistant,
            &reg.home_assistant,
            |c| c.base_url().as_str(),
        );
        out
    }

    fn read_registry<T>(&self, f: impl FnOnce(&ConnectorRegistry) -> T) -> Result<T, ApiError> {
        let guard = self
            .inner
            .read()
            .map_err(|_| ApiError::internal("connector registry unavailable"))?;
        Ok(f(&guard))
    }

    fn write_registry(&self, f: impl FnOnce(&mut ConnectorRegistry)) -> Result<(), String> {
        let mut guard = self
            .inner
            .write()
            .map_err(|_| "connector registry unavailable".to_owned())?;
        f(&mut guard);
        Ok(())
    }
}

/// Returns an authenticated Axum [`Router`] for `/api/v2/connectors` endpoints.
pub fn connectors_router(state: ConnectorsApiState) -> Router {
    Router::new()
        .route("/api/v2/connectors", get(list_connectors))
        .route("/api/v2/connectors/proxmox/{id}/nodes", get(proxmox_nodes))
        .route(
            "/api/v2/connectors/proxmox/{id}/nodes/{node}/guests",
            get(proxmox_node_guests),
        )
        .route(
            "/api/v2/connectors/docker",
            get(docker_hosts::list).post(docker_hosts::add),
        )
        .route(
            "/api/v2/connectors/docker/test",
            post(docker_hosts::test_new),
        )
        .route(
            "/api/v2/connectors/docker/{id}",
            delete(docker_hosts::remove),
        )
        .route(
            "/api/v2/connectors/docker/{id}/test",
            post(docker_hosts::test_saved),
        )
        .route(
            "/api/v2/connectors/docker-registries",
            get(docker_registries::list).post(docker_registries::add),
        )
        .route(
            "/api/v2/connectors/docker-registries/{id}",
            put(docker_registries::update).delete(docker_registries::remove),
        )
        .route(
            "/api/v2/connectors/docker/{id}/containers",
            get(docker_containers).post(docker::create),
        )
        .merge(docker::routes())
        .route(
            "/api/v2/connectors/docker/{id}/containers/{container_id}/{action}",
            post(docker_container_action),
        )
        .route("/api/v2/connectors/truenas/{id}/pools", get(truenas_pools))
        .route(
            "/api/v2/connectors/pbs/{id}/datastores",
            get(pbs_datastores),
        )
        .route(
            "/api/v2/connectors/homeassistant/{id}/states",
            get(homeassistant_states),
        )
        .route("/api/v2/connectors/probe", post(probe_service))
        .with_state(state)
}

fn push_summaries<T>(
    out: &mut Vec<ConnectorSummary>,
    kind: ConnectorKind,
    entries: &BTreeMap<String, Registered<T>>,
    base_url: impl Fn(&T) -> &str,
) {
    for (id, entry) in entries {
        out.push(ConnectorSummary {
            id: id.clone(),
            kind,
            name: entry.name.clone(),
            base_url: sanitize_summary_url(base_url(&entry.client)),
        });
    }
}

fn require_bearer(state: &ConnectorsApiState, headers: &HeaderMap) -> Result<(), ApiError> {
    http_util::require_bearer(&state.api_tokens, headers)
}
