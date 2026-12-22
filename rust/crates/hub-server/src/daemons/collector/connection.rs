//! Asks the connections that an admin added, and keeps the devices behind them in step.

use std::sync::Arc;
use std::time::Instant;

use labtether_client_core::connections::ConnectionKind;
use labtether_hub_db::{StoreError, StoredAsset};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::{CollectorSupervisor, ConnectorPollStatus, poll, read_lock, write_lock};
use crate::connections::{
    Access, Discovery, Inventory, Problem, asset_prefix, discover, is_asked_itself,
};

/// Status of a device that the Hub cannot ask about now.
const UNKNOWN: &str = "unknown";

/// A connection that is asked every minute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionTarget {
    pub id: String,
    pub name: String,
    pub access: Access,
}

impl CollectorSupervisor {
    pub(crate) const fn inventory(&self) -> &Inventory {
        &self.inventory
    }

    /// Adds a connection, or replaces the one with the same ID.
    pub(crate) fn register_connection(&self, target: ConnectionTarget) {
        write_lock(&self.connections).insert(target.id.clone(), target);
    }

    /// Stops asking a connection, but keeps its devices.
    fn pause_connection(&self, id: &str) {
        write_lock(&self.connections).remove(id);
        write_lock(&self.statuses).remove(id);
    }

    /// Forgets a connection, its last answer and every device behind it.
    pub(crate) async fn remove_connection(
        &self,
        id: &str,
        kind: ConnectionKind,
    ) -> Result<(), StoreError> {
        let _no_answer_comes_in = self.settling.lock().await;
        self.pause_connection(id);
        self.inventory.forget(id);
        let mut result = Ok(());
        for asset in self.behind(id, kind).await? {
            result = result.and(self.store.remove_asset(&asset.asset_id).await);
        }
        result
    }

    /// Asks one connection now instead of at the next interval.
    pub(crate) async fn poll_connection(&self, id: &str, now_unix: i64) {
        let target = read_lock(&self.connections).get(id).cloned();
        if let Some(target) = target {
            self.ask(target, now_unix).await;
        }
    }

    pub(super) async fn poll_connections(&self, now_unix: i64) -> Vec<ConnectorPollStatus> {
        let targets: Vec<_> = read_lock(&self.connections).values().cloned().collect();
        let semaphore = Arc::new(Semaphore::new(self.max_concurrency));
        let mut tasks = JoinSet::new();
        for target in targets {
            let (supervisor, permits) = (self.clone(), Arc::clone(&semaphore));
            tasks.spawn(async move {
                let _permit = permits.acquire_owned().await.ok()?;
                supervisor.ask(target, now_unix).await
            });
        }
        let results = tasks.join_all().await;
        results.into_iter().flatten().collect()
    }

    /// Returns `None` when the connection was changed or removed while it was asked.
    async fn ask(&self, target: ConnectionTarget, now_unix: i64) -> Option<ConnectorPollStatus> {
        let started = Instant::now();
        let ConnectionTarget { id, name, access } = &target;
        let answer = discover(access, id, name, now_unix).await;
        let latency = started.elapsed().as_millis();
        self.keep(&target, answer, latency, now_unix).await
    }

    /// Keeps what a connection answered.
    pub(crate) async fn keep(
        &self,
        target: &ConnectionTarget,
        answer: Result<Discovery, Problem>,
        latency_ms: u128,
        now_unix: i64,
    ) -> Option<ConnectorPollStatus> {
        let _one_at_a_time = self.settling.lock().await;
        if read_lock(&self.connections).get(&target.id) != Some(target) {
            return None;
        }
        let kind = target.access.kind;
        let (saved, metrics, mut status) = match answer {
            Ok(discovery) => {
                let count = discovery.assets.len();
                self.inventory.put(&target.id, discovery.found);
                let saved = self.save_all(&target.id, kind, discovery.assets).await;
                (saved, discovery.metrics, (count, None))
            }
            Err(problem) => {
                let saved = self.lose_sight(&target.id, kind, problem.silent).await;
                let secret = target.access.secret.as_str();
                let why = poll::sanitize_error(&problem.why, &[secret]);
                (saved, Vec::new(), (0, Some(why)))
            }
        };
        if let Err(err) = saved {
            eprintln!("labtether-hub: devices of {} not saved: {err}", target.name);
            status.1 = Some("The Hub could not save its devices.".to_owned());
        }
        let (discovered_assets, last_error) = status;
        let status = ConnectorPollStatus {
            id: target.id.clone(),
            name: target.name.clone(),
            kind: kind.slug().to_owned(),
            ok: last_error.is_none(),
            discovered_assets,
            latency_ms: u64::try_from(latency_ms).unwrap_or(u64::MAX),
            last_error,
            checked_unix: now_unix,
        };
        let detail = status.last_error.clone().unwrap_or_default();
        self.record_results(&status, metrics, &detail);
        write_lock(&self.statuses).insert(status.id.clone(), status.clone());
        Some(status)
    }

    /// Every device that is saved for a connection.
    async fn behind(&self, id: &str, kind: ConnectionKind) -> Result<Vec<StoredAsset>, StoreError> {
        let prefix = asset_prefix(kind, id);
        let mut assets = self.store.list_assets().await?;
        assets.retain(|asset| {
            let rest = asset.asset_id.strip_prefix(&prefix);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
        });
        Ok(assets)
    }

    /// Saves a complete answer. What is not in it any more does not exist any more.
    async fn save_all(
        &self,
        id: &str,
        kind: ConnectionKind,
        assets: Vec<StoredAsset>,
    ) -> Result<(), StoreError> {
        let mut gone = self.behind(id, kind).await?;
        gone.retain(|old| !assets.iter().any(|new| new.asset_id == old.asset_id));
        let mut result = self.save_assets(assets).await;
        for asset in gone {
            result = result.and(self.store.remove_asset(&asset.asset_id).await);
        }
        result
    }

    /// Nothing is known now about what is behind a connection that failed. Only a server that
    /// is itself the device keeps its status, and goes offline when it stays silent.
    async fn lose_sight(
        &self,
        id: &str,
        kind: ConnectionKind,
        silent: bool,
    ) -> Result<(), StoreError> {
        let assets = self.behind(id, kind).await?;
        let is_server = |asset: &StoredAsset| {
            let types = ["hypervisor-node", "nas", "storage-controller"];
            types.contains(&asset.device_type.as_deref().unwrap_or_default())
        };
        let servers = assets.iter().filter(|asset| is_server(asset)).count();
        let shows_itself = silent && is_asked_itself(kind, servers);
        let mut result = Ok(());
        for mut asset in assets {
            if asset.status == UNKNOWN || (shows_itself && is_server(&asset)) {
                continue;
            }
            asset.status = UNKNOWN.to_owned();
            result = result.and(self.store.upsert_asset(asset).await);
        }
        result
    }
}
