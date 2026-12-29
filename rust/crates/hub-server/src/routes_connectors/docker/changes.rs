//! Containers that are being created or updated. A pull can take minutes, so the app reads
//! here how far it is, and how it ended.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use labtether_client_core::containers::ContainerChange;
use labtether_hub_db::unix_now;

use super::super::{ConnectorsApiState, require_bearer};
use super::ApiError;

const MAX_RUNNING: usize = 10;
const MAX_KEPT: usize = 50;
/// How long a finished change stays in the list.
const KEPT_SECS: i64 = 10 * 60;

#[derive(Clone, Default)]
pub(in super::super) struct ContainerChanges(Arc<Mutex<Known>>);

#[derive(Default)]
struct Known {
    last_id: u64,
    all: VecDeque<ContainerChange>,
}

impl ContainerChanges {
    fn lock(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Two changes of one container cannot run at the same time.
    pub(super) fn begin(
        &self,
        host: (&str, &str),
        name: &str,
        kind: &str,
    ) -> Result<Change, ApiError> {
        let mut known = self.lock();
        let running = known.all.iter().filter(|change| change.ok.is_none());
        if running
            .clone()
            .any(|change| change.connector_id == host.0 && change.name == name)
        {
            return Err(ApiError::conflict(format!(
                "{name} on {} is already being changed.",
                host.1
            )));
        }
        if running.count() >= MAX_RUNNING {
            return Err(ApiError::too_many_requests(
                "Too many containers are being changed. Wait for one to finish.",
            ));
        }
        known.last_id += 1;
        let id = known.last_id;
        known.all.push_front(ContainerChange {
            id,
            connector_id: host.0.to_owned(),
            host_name: host.1.to_owned(),
            name: name.to_owned(),
            kind: kind.to_owned(),
            started_unix: unix_now(),
            ..ContainerChange::default()
        });
        Ok(Change {
            changes: self.clone(),
            id,
        })
    }

    pub(super) fn is_active(&self, connector_id: &str, name: &str) -> bool {
        self.lock().all.iter().any(|change| {
            change.ok.is_none() && change.connector_id == connector_id && change.name == name
        })
    }

    fn list(&self) -> Vec<ContainerChange> {
        let mut known = self.lock();
        let oldest = unix_now() - KEPT_SECS;
        known
            .all
            .retain(|change| change.finished_unix.is_none_or(|at| at >= oldest));
        known.all.truncate(MAX_KEPT);
        known.all.iter().cloned().collect()
    }
}

/// One change that runs. Dropping it without an end counts as a failure.
pub(super) struct Change {
    changes: ContainerChanges,
    id: u64,
}

impl Change {
    pub(super) fn step(&self, step: impl Into<String>) {
        self.edit(|change| change.step = step.into());
    }

    pub(super) fn finish(&self, ok: bool, message: &str) {
        self.edit(|change| {
            change.ok = Some(ok);
            change.message = message.to_owned();
            change.finished_unix = Some(unix_now());
        });
    }

    pub(super) fn record(&self) -> ContainerChange {
        let known = self.changes.lock();
        let found = known.all.iter().find(|change| change.id == self.id);
        found.cloned().unwrap_or_default()
    }

    fn edit(&self, edit: impl FnOnce(&mut ContainerChange)) {
        let mut known = self.changes.lock();
        let found = known.all.iter_mut().find(|change| change.id == self.id);
        if let Some(change) = found.filter(|change| change.ok.is_none()) {
            edit(change);
        }
    }
}

impl Drop for Change {
    fn drop(&mut self) {
        self.finish(false, "The Hub could not finish this.");
    }
}

pub(super) async fn list(
    State(state): State<ConnectorsApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ContainerChange>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.changes.list()))
}
