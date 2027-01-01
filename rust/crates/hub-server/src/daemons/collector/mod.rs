//! Background collector supervisor for infrastructure connectors and service probes.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

mod clients;
mod connection;
mod poll;
#[cfg(test)]
mod tests;

use labtether_connector_docker::ClientIdentity;
use labtether_connector_integrations::{HomeAssistantConfig, ProbeConfig};
use labtether_connector_proxmox::ProxmoxConfig;
use labtether_hub_core::telemetry::{
    MetricPoint, SyntheticCheck, SyntheticKind, SyntheticRegistry, SyntheticResult, TelemetryStore,
};
use labtether_hub_db::{HubStore, NEVER_SEEN, StoreError, StoredAsset, unix_now};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::MissedTickBehavior;

pub(crate) use connection::ConnectionTarget;
pub(crate) use poll::docker_asset_id;

use crate::connections::Inventory;

/// Maximum connector polls allowed to run concurrently in one cycle.
pub const DEFAULT_MAX_CONCURRENCY: usize = 4;

/// Default per-target poll timeout enforced by [`CollectorSupervisor`].
pub const DEFAULT_POLL_TIMEOUT: Duration = Duration::from_secs(10);

const DEFAULT_INTERVAL_SECS: u32 = 60;
pub(super) const MAX_ERROR_CHARS: usize = 512;

/// Validation error returned when registering a connector target.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("invalid connector target {field}: {reason}")]
pub struct CollectorError {
    pub field: &'static str,
    pub reason: &'static str,
}

/// Configured connector or synthetic web probe managed by [`CollectorSupervisor`].
#[derive(Clone, PartialEq, Eq)]
pub enum ConnectorTarget {
    Proxmox {
        id: String,
        name: String,
        config: ProxmoxConfig,
    },
    Docker {
        id: String,
        name: String,
        base_url: String,
        ca_pem: Option<String>,
        identity: Option<ClientIdentity>,
        strict_pq: bool,
    },
    Portainer {
        id: String,
        name: String,
        base_url: String,
        api_key: String,
        ca_pem: Option<String>,
        strict_pq: bool,
    },
    TrueNas {
        id: String,
        name: String,
        base_url: String,
        api_key: String,
        ca_pem: Option<String>,
        strict_pq: bool,
    },
    Pbs {
        id: String,
        name: String,
        base_url: String,
        token_id: String,
        token_secret: String,
        ca_pem: Option<String>,
        strict_pq: bool,
    },
    HomeAssistant {
        id: String,
        name: String,
        config: HomeAssistantConfig,
    },
    WebService {
        id: String,
        name: String,
        url: String,
        config: ProbeConfig,
    },
}

impl ConnectorTarget {
    /// Returns the target identifier.
    pub fn id(&self) -> &str {
        self.meta().0
    }

    /// Returns the target display name.
    pub fn name(&self) -> &str {
        self.meta().1
    }

    /// Returns the connector kind label.
    pub fn kind(&self) -> &'static str {
        self.meta().3
    }

    pub(super) fn meta(&self) -> (&str, &str, &str, &'static str) {
        match self {
            Self::Proxmox { id, name, config } => (id, name, &config.base_url, "proxmox"),
            Self::Docker {
                id, name, base_url, ..
            } => (id, name, base_url, "docker"),
            Self::Portainer {
                id, name, base_url, ..
            } => (id, name, base_url, "portainer"),
            Self::TrueNas {
                id, name, base_url, ..
            } => (id, name, base_url, "truenas"),
            Self::Pbs {
                id, name, base_url, ..
            } => (id, name, base_url, "pbs"),
            Self::HomeAssistant { id, name, config } => {
                (id, name, &config.base_url, "homeassistant")
            }
            Self::WebService { id, name, url, .. } => (id, name, url, "webservice"),
        }
    }

    pub(super) fn secrets(&self) -> Vec<&str> {
        match self {
            Self::Proxmox { config, .. } => vec![config.token_secret.as_str()],
            Self::Portainer { api_key, .. } | Self::TrueNas { api_key, .. } => {
                vec![api_key.as_str()]
            }
            Self::Pbs {
                token_id,
                token_secret,
                ..
            } => vec![token_id.as_str(), token_secret.as_str()],
            Self::HomeAssistant { config, .. } => vec![config.token.as_str()],
            Self::Docker { identity, .. } => {
                identity.iter().map(|pair| pair.key_pem.as_str()).collect()
            }
            Self::WebService { .. } => Vec::new(),
        }
    }
}

impl fmt::Debug for ConnectorTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (id, name, endpoint, kind) = self.meta();
        let mut out = f.debug_struct(kind);
        out.field("id", &id)
            .field("name", &name)
            .field("endpoint", &endpoint);
        let redact_pem = |pem: &Option<String>| pem.as_deref().map(|_| "[PROVIDED]");
        let (ca_pem, strict_pq) = match self {
            Self::Proxmox { config, .. } => {
                out.field("token_id", &config.token_id)
                    .field("token_secret", &"[REDACTED]");
                (&config.ca_pem, config.strict_pq)
            }
            Self::Docker {
                ca_pem, strict_pq, ..
            } => (ca_pem, *strict_pq),
            Self::Portainer {
                ca_pem, strict_pq, ..
            }
            | Self::TrueNas {
                ca_pem, strict_pq, ..
            } => {
                out.field("api_key", &"[REDACTED]");
                (ca_pem, *strict_pq)
            }
            Self::Pbs {
                ca_pem, strict_pq, ..
            } => {
                out.field("token_id", &"[REDACTED]")
                    .field("token_secret", &"[REDACTED]");
                (ca_pem, *strict_pq)
            }
            Self::HomeAssistant { config, .. } => {
                out.field("token", &"[REDACTED]");
                (&config.ca_pem, config.strict_pq)
            }
            Self::WebService { config, .. } => {
                out.field("allow_private", &config.allow_private);
                (&config.ca_pem, config.strict_pq)
            }
        };
        out.field("ca_pem", &redact_pem(ca_pem))
            .field("strict_pq", &strict_pq)
            .finish()
    }
}

/// Latest poll outcome recorded for a registered connector target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorPollStatus {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub ok: bool,
    pub discovered_assets: usize,
    pub latency_ms: u64,
    pub last_error: Option<String>,
    pub checked_unix: i64,
}

/// Polls registered connectors with bounded concurrency and records assets and telemetry.
#[derive(Clone, Debug)]
pub struct CollectorSupervisor {
    store: Arc<dyn HubStore>,
    telemetry: Arc<RwLock<TelemetryStore>>,
    synthetics: Arc<RwLock<SyntheticRegistry>>,
    targets: Arc<RwLock<BTreeMap<String, ConnectorTarget>>>,
    statuses: Arc<RwLock<BTreeMap<String, ConnectorPollStatus>>>,
    connections: Arc<RwLock<BTreeMap<String, ConnectionTarget>>>,
    clients: clients::ClientCache,
    inventory: Inventory,
    /// Answers of connections are kept one at a time.
    settling: Arc<AsyncMutex<()>>,
    timeout: Duration,
    max_concurrency: usize,
}

impl CollectorSupervisor {
    /// Creates a supervisor with default timeout and max concurrency of 4.
    pub fn new(store: Arc<dyn HubStore>, telemetry: Arc<RwLock<TelemetryStore>>) -> Self {
        Self {
            store,
            telemetry,
            synthetics: Arc::new(RwLock::new(SyntheticRegistry::default())),
            targets: Arc::new(RwLock::new(BTreeMap::new())),
            statuses: Arc::new(RwLock::new(BTreeMap::new())),
            connections: Arc::default(),
            clients: clients::ClientCache::default(),
            inventory: Inventory::default(),
            settling: Arc::default(),
            timeout: DEFAULT_POLL_TIMEOUT,
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
        }
    }

    /// Overrides the per-target poll timeout when non-zero.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        if !timeout.is_zero() {
            self.timeout = timeout;
        }
        self
    }

    /// Caps concurrent polls in `[1, DEFAULT_MAX_CONCURRENCY]`.
    pub fn with_max_concurrency(mut self, max_concurrency: usize) -> Self {
        self.max_concurrency = max_concurrency.clamp(1, DEFAULT_MAX_CONCURRENCY);
        self
    }

    /// Uses a caller-provided [`SyntheticRegistry`] for probe results.
    pub fn with_synthetics(mut self, synthetics: Arc<RwLock<SyntheticRegistry>>) -> Self {
        self.synthetics = synthetics;
        self
    }

    /// Returns the shared telemetry store.
    pub fn telemetry(&self) -> &Arc<RwLock<TelemetryStore>> {
        &self.telemetry
    }

    /// Returns the shared synthetic check registry.
    pub fn synthetics(&self) -> &Arc<RwLock<SyntheticRegistry>> {
        &self.synthetics
    }

    /// Registers or replaces a connector target by ID.
    pub fn register_target(&self, target: ConnectorTarget) -> Result<(), CollectorError> {
        let (raw_id, raw_name, raw_endpoint, _) = target.meta();
        let id = raw_id.trim().to_owned();
        let name = raw_name.trim().to_owned();
        validate_text("id", &id)?;
        validate_text("name", &name)?;
        let endpoint = raw_endpoint.trim().replace('\0', " ");
        let check = SyntheticCheck {
            id: id.clone(),
            name,
            kind: SyntheticKind::Http,
            target: if endpoint.is_empty() {
                id.clone()
            } else {
                endpoint
            },
            interval_secs: DEFAULT_INTERVAL_SECS,
            timeout_ms: self.timeout.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
            enabled: true,
        };
        let _ = write_lock(&self.synthetics).register(check);
        self.clients.remove(&id);
        write_lock(&self.targets).insert(id, target);
        Ok(())
    }

    /// Forgets a Docker host, its last result and its device.
    pub async fn remove_docker_target(&self, id: &str) -> Result<(), StoreError> {
        write_lock(&self.targets).remove(id);
        self.clients.remove(id);
        write_lock(&self.statuses).remove(id);
        write_lock(&self.synthetics).remove(id);
        self.store.remove_asset(&poll::docker_asset_id(id)).await
    }

    /// Returns the latest status recorded for every polled target, ordered by ID.
    pub fn list_statuses(&self) -> Vec<ConnectorPollStatus> {
        read_lock(&self.statuses).values().cloned().collect()
    }

    /// Polls every registered target once with bounded concurrency and fault isolation.
    pub async fn poll_once(&self, now_unix: i64) -> Vec<ConnectorPollStatus> {
        let targets = read_lock(&self.targets).values().cloned().collect();
        let (mut results, connections) = tokio::join!(
            self.poll(targets, now_unix),
            self.poll_connections(now_unix)
        );
        results.extend(connections);
        results
    }

    /// Polls one target now instead of at the next interval.
    pub async fn poll_target(&self, id: &str, now_unix: i64) {
        let target = read_lock(&self.targets).get(id).cloned();
        self.poll(target.into_iter().collect(), now_unix).await;
    }

    async fn poll(&self, targets: Vec<ConnectorTarget>, now_unix: i64) -> Vec<ConnectorPollStatus> {
        let semaphore = Arc::new(Semaphore::new(self.max_concurrency));
        let timeout = self.timeout;
        let mut tasks = JoinSet::new();
        for target in targets {
            let permit_pool = Arc::clone(&semaphore);
            let clients = self.clients.clone();
            tasks.spawn(async move {
                let _permit = permit_pool.acquire_owned().await.ok()?;
                Some(poll::poll_target_bounded(target, timeout, now_unix, &clients).await)
            });
        }
        let mut results = Vec::new();
        while let Some(Ok(Some((mut status, assets, metrics, mut detail)))) =
            tasks.join_next().await
        {
            // Removed while it was asked.
            if !read_lock(&self.targets).contains_key(&status.id) {
                continue;
            }
            if let Err(err) = self.save_assets(assets).await {
                detail = poll::sanitize_error(&err.to_string(), &[]);
                status.ok = false;
                status.last_error = Some(detail.clone());
            }
            self.record_results(&status, metrics, &detail);
            write_lock(&self.statuses).insert(status.id.clone(), status.clone());
            results.push(status);
        }
        results.sort_by(|a, b| a.id.cmp(&b.id));
        results
    }

    /// Stores what a connector reported. A device that is not online now keeps the time
    /// it was last online, which only the store knows after a restart.
    async fn save_assets(&self, mut assets: Vec<StoredAsset>) -> Result<(), StoreError> {
        if assets.iter().any(|a| a.last_seen_unix == NEVER_SEEN) {
            let known = self.store.list_assets().await?;
            for asset in assets.iter_mut().filter(|a| a.last_seen_unix == NEVER_SEEN) {
                if let Some(before) = known.iter().find(|a| a.asset_id == asset.asset_id) {
                    asset.last_seen_unix = before.last_seen_unix;
                }
            }
        }
        let mut result = Ok(());
        for asset in assets {
            result = result.and(self.store.upsert_asset(asset).await);
        }
        result
    }

    /// Spawns a periodic collector loop that exits when `shutdown` becomes `true`.
    pub fn spawn(self, interval: Duration, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let period = if interval.is_zero() {
            Duration::from_secs(u64::from(DEFAULT_INTERVAL_SECS))
        } else {
            interval
        };
        tokio::spawn(async move {
            if *shutdown.borrow() {
                return;
            }
            let mut ticker = tokio::time::interval(period);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        if *shutdown.borrow() {
                            break;
                        }
                        self.poll_once(unix_now()).await;
                    }
                }
            }
        })
    }

    fn record_results(&self, status: &ConnectorPollStatus, extra: Vec<MetricPoint>, detail: &str) {
        let asset_id = format!("connector:{}", status.id);
        let mut telemetry = write_lock(&self.telemetry);
        let up = f64::from(u8::from(status.ok));
        for (metric, value) in [
            ("connector.up", up),
            ("connector.latency_ms", status.latency_ms as f64),
            (
                "connector.discovered_assets",
                status.discovered_assets as f64,
            ),
        ] {
            let _ = telemetry.ingest(poll::metric_point(
                &asset_id,
                metric,
                value,
                status.checked_unix,
            ));
        }
        for point in extra {
            let _ = telemetry.ingest(point);
        }
        drop(telemetry);
        let _ = write_lock(&self.synthetics).record_result(SyntheticResult {
            check_id: status.id.clone(),
            ok: status.ok,
            latency_ms: Some(status.latency_ms as f64),
            status_detail: poll::sanitize_error(detail, &[]),
            checked_unix: status.checked_unix,
        });
    }
}

fn validate_text(field: &'static str, value: &str) -> Result<(), CollectorError> {
    if value.is_empty() {
        return Err(CollectorError {
            field,
            reason: "must not be empty",
        });
    }
    if value.as_bytes().contains(&0) {
        return Err(CollectorError {
            field,
            reason: "must not contain NUL bytes",
        });
    }
    Ok(())
}

fn read_lock<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write_lock<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}
