//! Cached connector HTTP/TLS clients so periodic polls reuse TLS configs and pools.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use labtether_connector_docker::{DockerClient, PortainerClient};
use labtether_connector_integrations::{HomeAssistantClient, WebServiceProbe};
use labtether_connector_proxmox::ProxmoxClient;
use labtether_connector_storage::{PbsClient, TrueNasClient};

use super::ConnectorTarget;

pub(super) enum CachedClient {
    Proxmox(ProxmoxClient),
    Docker(DockerClient),
    Portainer(PortainerClient),
    TrueNas(TrueNasClient),
    Pbs(PbsClient),
    HomeAssistant(HomeAssistantClient),
    WebService(WebServiceProbe),
}

struct Entry {
    target: ConnectorTarget,
    timeout: Duration,
    client: Arc<CachedClient>,
}

/// Thread-safe cache of built connector clients keyed by target ID.
#[derive(Clone, Default)]
pub(super) struct ClientCache {
    entries: Arc<RwLock<BTreeMap<String, Entry>>>,
}

impl std::fmt::Debug for ClientCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let len = self
            .entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        f.debug_struct("ClientCache").field("len", &len).finish()
    }
}

impl ClientCache {
    pub(super) fn remove(&self, id: &str) {
        self.entries
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    pub(super) fn get_or_build(
        &self,
        target: &ConnectorTarget,
        timeout: Duration,
    ) -> Result<Arc<CachedClient>, String> {
        let id = target.id().trim();
        {
            let guard = self.entries.read().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = guard.get(id)
                && entry.timeout == timeout
                && &entry.target == target
            {
                return Ok(Arc::clone(&entry.client));
            }
        }
        let client = Arc::new(build_client(target, timeout)?);
        self.entries
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                id.to_owned(),
                Entry {
                    target: target.clone(),
                    timeout,
                    client: Arc::clone(&client),
                },
            );
        Ok(client)
    }
}

fn build_client(target: &ConnectorTarget, timeout: Duration) -> Result<CachedClient, String> {
    match target {
        ConnectorTarget::Proxmox { config, .. } => ProxmoxClient::new(config.clone())
            .map(CachedClient::Proxmox)
            .map_err(|e| e.to_string()),
        ConnectorTarget::Docker {
            base_url,
            ca_pem,
            identity,
            strict_pq,
            ..
        } => {
            let ca_bytes = clean_pem(ca_pem).map(str::as_bytes);
            DockerClient::with_identity(base_url, ca_bytes, identity.as_ref(), *strict_pq)
                .map(|c| CachedClient::Docker(c.with_timeout(timeout)))
                .map_err(|e| e.to_string())
        }
        ConnectorTarget::Portainer {
            base_url,
            api_key,
            ca_pem,
            strict_pq,
            ..
        } => {
            let ca_bytes = clean_pem(ca_pem).map(str::as_bytes);
            PortainerClient::with_tls(base_url, api_key.as_str(), ca_bytes, *strict_pq)
                .map(|c| CachedClient::Portainer(c.with_timeout(timeout)))
                .map_err(|e| e.to_string())
        }
        ConnectorTarget::TrueNas {
            base_url,
            api_key,
            ca_pem,
            strict_pq,
            ..
        } => TrueNasClient::with_tls(base_url, api_key.as_str(), clean_pem(ca_pem), *strict_pq)
            .map(|c| CachedClient::TrueNas(c.with_timeout(timeout)))
            .map_err(|e| e.to_string()),
        ConnectorTarget::Pbs {
            base_url,
            token_id,
            token_secret,
            ca_pem,
            strict_pq,
            ..
        } => PbsClient::with_tls(
            base_url,
            token_id.as_str(),
            token_secret.as_str(),
            clean_pem(ca_pem),
            *strict_pq,
        )
        .map(|c| CachedClient::Pbs(c.with_timeout(timeout)))
        .map_err(|e| e.to_string()),
        ConnectorTarget::HomeAssistant { config, .. } => {
            let mut cfg = config.clone();
            cfg.timeout = bounded_timeout(cfg.timeout, timeout);
            HomeAssistantClient::new(cfg)
                .map(CachedClient::HomeAssistant)
                .map_err(|e| e.to_string())
        }
        ConnectorTarget::WebService { config, .. } => {
            let mut cfg = config.clone();
            cfg.timeout = bounded_timeout(cfg.timeout, timeout);
            WebServiceProbe::new(cfg)
                .map(CachedClient::WebService)
                .map_err(|e| e.to_string())
        }
    }
}

fn bounded_timeout(configured: Duration, limit: Duration) -> Duration {
    if configured.is_zero() {
        limit
    } else {
        configured.min(limit)
    }
}

fn clean_pem(raw: &Option<String>) -> Option<&str> {
    raw.as_deref().map(str::trim).filter(|s| !s.is_empty())
}
