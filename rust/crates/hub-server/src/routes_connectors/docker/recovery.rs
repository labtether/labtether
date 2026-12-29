//! Recovery of Docker container updates interrupted by a Hub crash or restart.
//!
//! Before a swap mutates containers on a Docker host, `replace.rs` writes a row to
//! `pending_container_swaps`. When the swap finishes or rolls back cleanly, the row is removed.
//! If the Hub stops mid-swap, startup (or the next live container check / update once the host is
//! reachable) inspects the exact recorded container IDs and either removes the stopped backup
//! `<name>-old-…` (if the new container already took over cleanly) or removes the unfinished
//! replacement and restores the original container.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use labtether_connector_docker::{ConnectorError, ContainerAction, ContainerDetails, DockerClient};
use labtether_hub_db::pg_container_swaps::PgPendingSwapRow;
use tokio::sync::Mutex as AsyncMutex;

use super::super::ConnectorsApiState;
use super::runs_the_hub;

const RECOVERY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Default)]
pub(in super::super) struct PendingSwaps {
    rows: Arc<RwLock<BTreeMap<String, PgPendingSwapRow>>>,
    guard: Arc<AsyncMutex<()>>,
}

impl PendingSwaps {
    fn is_empty(&self) -> bool {
        self.rows
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    fn all(&self) -> Vec<PgPendingSwapRow> {
        self.rows
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    fn insert(&self, row: PgPendingSwapRow) {
        self.rows
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(row.id.clone(), row);
    }

    fn set_new_id(&self, id: &str, new_id: &str) {
        let mut rows = self.rows.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(row) = rows.get_mut(id) {
            row.new_id = Some(new_id.to_owned());
        }
    }

    fn remove(&self, id: &str) {
        self.rows
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }
}

impl ConnectorsApiState {
    /// Loads pending swaps from the database into memory during Hub startup.
    pub(in super::super) async fn load_pending_swaps(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let rows = pg
            .secrets
            .list_pending_swaps()
            .await
            .map_err(|err| format!("hydrate pending container swaps: {err}"))?;
        for row in rows {
            self.swaps.insert(row);
        }
        Ok(())
    }

    pub(in super::super) fn has_pending_swaps(&self) -> bool {
        !self.swaps.is_empty()
    }

    pub(super) async fn record_pending_swap(&self, row: PgPendingSwapRow) {
        self.swaps.insert(row.clone());
        if let Some(pg) = &self.pg
            && let Err(err) = pg.secrets.insert_pending_swap(&row).await
        {
            eprintln!("labtether-hub: pending swap {} not saved: {err}", row.id);
        }
    }

    pub(super) async fn set_pending_swap_new_id(&self, id: &str, new_id: &str) {
        self.swaps.set_new_id(id, new_id);
        if let Some(pg) = &self.pg
            && let Err(err) = pg.secrets.set_pending_swap_new_id(id, new_id).await
        {
            eprintln!("labtether-hub: pending swap {id} update failed: {err}");
        }
    }

    pub(super) async fn clear_pending_swap(&self, id: &str) {
        self.swaps.remove(id);
        if let Some(pg) = &self.pg
            && let Err(err) = pg.secrets.delete_pending_swap(id).await
        {
            eprintln!("labtether-hub: pending swap {id} delete failed: {err}");
        }
    }

    /// Removes pending swap rows belonging to a deleted Docker host.
    pub(in super::super) async fn clear_pending_swaps_for_host(&self, connector_id: &str) {
        for row in self.swaps.all() {
            if row.connector_id == connector_id {
                self.clear_pending_swap(&row.id).await;
            }
        }
    }

    /// Recovers any interrupted container updates across connected Docker hosts.
    pub async fn recover_pending_swaps(&self) {
        if self.swaps.is_empty() {
            return;
        }
        let _guard = self.swaps.guard.lock().await;
        self.recover_locked().await;
    }

    /// Triggers background recovery if any swaps remain pending and recovery is not already running.
    pub(in super::super) fn try_recover_pending_swaps(&self) {
        if self.swaps.is_empty() {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let Ok(_guard) = state.swaps.guard.try_lock() else {
                return;
            };
            state.recover_locked().await;
        });
    }

    async fn recover_locked(&self) {
        for swap in self.swaps.all() {
            if self
                .changes
                .is_active(&swap.connector_id, &swap.container_name)
            {
                continue;
            }
            let Ok((host, client)) = self.docker_host(&swap.connector_id) else {
                continue;
            };
            let client = client.with_timeout(RECOVERY_TIMEOUT);
            let Some(detail) = recover_one(&client, &swap).await else {
                continue;
            };
            self.clear_pending_swap(&swap.id).await;
            if !detail.is_empty() {
                let target = format!("{} on {host}", swap.container_name);
                self.audit
                    .record_for(
                        &swap.actor,
                        "container.update.recovered",
                        &target,
                        "applied",
                        &detail,
                    )
                    .await;
            }
        }
    }
}

/// Returns `Some(audit_detail)` once the swap is resolved (empty if already clean), or `None`
/// when a transient host error requires keeping the row and retrying later.
async fn recover_one(client: &DockerClient, swap: &PgPendingSwapRow) -> Option<String> {
    let old = inspect_opt(client, &swap.old_id).await.ok()?;
    let new = find_new(client, swap).await.ok()?;

    if old.as_ref().is_some_and(|c| runs_the_hub(&c.id))
        || new.as_ref().is_some_and(|c| runs_the_hub(&c.id))
    {
        return Some(String::new());
    }

    let Some(old) = old else {
        // Backup container is already gone; nothing left to clean up.
        return Some(String::new());
    };

    if let Some(new) = &new
        && old.name == swap.aside_name
        && !old.state.running
        && new.name == swap.container_name
        && new_is_healthy(new, swap.was_running)
    {
        remove_ign_404(client, &old.id).await.ok()?;
        return Some(format!(
            "removed leftover {} after {} started",
            swap.aside_name, swap.container_name
        ));
    }

    // Interrupted before the replacement took over cleanly: drop the unfinished replacement and
    // restore the original container under its real name.
    let temp_new_name = format!("{}-new", swap.aside_name);
    if let Some(new) = new
        && (new.name == temp_new_name
            || (new.name == swap.container_name && old.name == swap.aside_name))
    {
        remove_ign_404(client, &new.id).await.ok()?;
    }
    if old.name == swap.aside_name {
        client
            .rename_container(&old.id, &swap.container_name)
            .await
            .ok()?;
    }
    if swap.was_running && !old.state.running {
        start_ign_304(client, &old.id).await.ok()?;
    }
    Some(format!(
        "restored {} on its previous image after an interrupted update",
        swap.container_name
    ))
}

fn new_is_healthy(new: &ContainerDetails, was_running: bool) -> bool {
    if !was_running {
        return true;
    }
    new.state.running && !new.state.restarting && new.health != "unhealthy"
}

async fn find_new(
    client: &DockerClient,
    swap: &PgPendingSwapRow,
) -> Result<Option<ContainerDetails>, ConnectorError> {
    if let Some(new_id) = &swap.new_id {
        return inspect_opt(client, new_id).await;
    }
    let temp_new_name = format!("{}-new", swap.aside_name);
    let containers = client.list_containers(true).await?;
    let matched = containers.into_iter().find(|item| {
        item.names
            .iter()
            .any(|name| name.trim_start_matches('/') == temp_new_name)
    });
    match matched {
        Some(item) => inspect_opt(client, &item.id).await,
        None => Ok(None),
    }
}

async fn inspect_opt(
    client: &DockerClient,
    id: &str,
) -> Result<Option<ContainerDetails>, ConnectorError> {
    match client.container(id).await {
        Ok(details) => Ok(Some(details)),
        Err(ConnectorError::HttpStatus { status: 404, .. }) => Ok(None),
        Err(err) => Err(err),
    }
}

async fn remove_ign_404(client: &DockerClient, id: &str) -> Result<(), ConnectorError> {
    match client.remove_container(id, true).await {
        Ok(()) | Err(ConnectorError::HttpStatus { status: 404, .. }) => Ok(()),
        Err(err) => Err(err),
    }
}

async fn start_ign_304(client: &DockerClient, id: &str) -> Result<(), ConnectorError> {
    match client.container_action(id, ContainerAction::Start).await {
        Ok(()) | Err(ConnectorError::HttpStatus { status: 304, .. }) => Ok(()),
        Err(err) => Err(err),
    }
}
