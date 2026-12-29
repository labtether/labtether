//! Fleet API handlers for update plans, and Hub backup export/restore.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_db::{DbHold, HubSnapshot, HubStore, StoreError, unix_now};

use crate::access;
use crate::pg_backing::PgHubRepos;
use crate::restore_hold::Restoring;

use super::models::{
    BackupRestoreResponse, CreateUpdatePlanRequest, MAX_DESC_LEN, MAX_NAME_LEN, MAX_PLAN_SCOPES,
    MAX_PLAN_TARGETS, MAX_SCOPE_LEN, MAX_TARGET_LEN, UpdatePlanRecord,
};
use super::validation::{normalize_unique_list, optional_trimmed, require_trimmed, validate_token};
use super::{
    ApiError, FleetApiState, MAX_BACKUP_BYTES, MAX_REQUEST_BYTES, read_json_body, require_bearer,
};

pub(super) async fn list_update_plans(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<UpdatePlanRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let guard = state
        .data
        .read()
        .map_err(|_| ApiError::internal("fleet state lock failed"))?;
    Ok(Json(guard.update_plans.clone()))
}

pub(super) async fn create_update_plan(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<UpdatePlanRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateUpdatePlanRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let name = require_trimmed(&req.name, "update plan name", MAX_NAME_LEN)
        .map_err(ApiError::bad_request)?;
    let targets = normalize_unique_list(
        &req.targets,
        "targets",
        MAX_PLAN_TARGETS,
        MAX_TARGET_LEN,
        false,
    )
    .map_err(ApiError::bad_request)?;
    if targets.is_empty() {
        return Err(ApiError::bad_request("at least one target is required"));
    }
    let _groups_stay = state.group_changes.lock().await;
    let targets = state.saved_targets(targets).await?;
    if req.scopes.is_empty() || req.scopes.len() > MAX_PLAN_SCOPES {
        return Err(ApiError::bad_request(format!(
            "scopes must contain between 1 and {MAX_PLAN_SCOPES} entries"
        )));
    }
    let mut scope_set = BTreeSet::new();
    for scope in &req.scopes {
        scope_set.insert(
            validate_token(scope, "scope", MAX_SCOPE_LEN, false).map_err(ApiError::bad_request)?,
        );
    }
    let notes =
        optional_trimmed(&req.notes, "notes", MAX_DESC_LEN).map_err(ApiError::bad_request)?;

    let record = {
        let mut guard = state
            .data
            .write()
            .map_err(|_| ApiError::internal("fleet state lock failed"))?;
        let record = UpdatePlanRecord {
            id: guard.next_prefixed_id("upd"),
            name,
            targets,
            scopes: scope_set.into_iter().collect(),
            notes,
            status: "planned".to_owned(),
            created_unix: unix_now(),
            results: Vec::new(),
        };
        guard.update_plans.push(record.clone());
        record
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_update_plan(pg, &record).await?;
    }
    let audit = &state.audit;
    audit
        .record("update_plan.create", &record.id, "succeeded", &record.name)
        .await;
    Ok((StatusCode::CREATED, Json(record)))
}

pub(super) async fn export_backup(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<HubSnapshot>, ApiError> {
    require_bearer(&state, &headers)?;
    let store = state
        .store
        .as_ref()
        .ok_or_else(|| ApiError::unavailable("backup store is not configured"))?;
    let snapshot = store
        .export_snapshot()
        .await
        .map_err(|err| ApiError::internal(err.to_string()))?;
    Ok(Json(snapshot))
}

pub(super) async fn restore_backup(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<BackupRestoreResponse>, ApiError> {
    require_bearer(&state, &headers)?;
    let store = state
        .store
        .as_ref()
        .ok_or_else(|| ApiError::unavailable("backup store is not configured"))?;
    let bytes = to_bytes(body, MAX_BACKUP_BYTES)
        .await
        .map_err(|_| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "backup payload too large"))?;
    let snapshot = HubSnapshot::from_json_slice(&bytes)
        .map_err(|err| ApiError::bad_request(err.to_string()))?;
    let restoring = state.restore_hold.begin()?;
    let (store, actor) = (Arc::clone(store), access::actor());
    // It must not stop halfway when the client goes away.
    let work = tokio::spawn(async move { state.restore(store, snapshot, restoring, &actor).await });
    work.await
        .unwrap_or_else(|_| Err(ApiError::internal("The Hub could not restore this backup.")))
        .map(Json)
}

impl FleetApiState {
    /// Replaces the database. What the Hub keeps in memory is then out of date, so with
    /// PostgreSQL the Hub writes nothing more and takes no requests until it is restarted.
    async fn restore(
        &self,
        store: Arc<dyn HubStore>,
        snapshot: HubSnapshot,
        restoring: Restoring,
        actor: &str,
    ) -> Result<BackupRestoreResponse, ApiError> {
        let _changes = self.group_changes.lock().await;
        let answer = BackupRestoreResponse {
            restored: true,
            assets: snapshot.assets.len(),
            alerts: snapshot.alerts.len(),
            restart_required: self.pg.is_some(),
        };
        let failed = |err| match err {
            StoreError::InvalidSnapshot(_) => ApiError::bad_request(err.to_string()),
            other => ApiError::internal(other.to_string()),
        };
        let action = "backup.restore";
        let Some(pg) = &self.pg else {
            store.restore_snapshot(snapshot).await.map_err(failed)?;
            let audit = &self.audit;
            audit
                .record_for(actor, action, "hub", "succeeded", "")
                .await;
            return Ok(answer);
        };
        // A run that ends from here on cannot save its result, neither while the backup loads
        // nor after it. A run that goes on holds no connection, so this does not wait for it.
        let hold = DbHold::take(pg.pool()).await.map_err(|err| {
            eprintln!("labtether-hub: backup not restored: {err}");
            ApiError::unavailable("The database is busy, so nothing was restored. Try again.")
        })?;
        let database = hold.connect().await.map_err(failed)?;
        let restored = database.hub_store().restore_snapshot(snapshot).await;
        restored.map_err(failed)?;
        let audit = PgHubRepos::from_persistent(&database);
        let saved = audit.persist_audit_entry(actor, action, "hub", "succeeded", "", unix_now());
        if let Err(err) = saved.await {
            eprintln!("labtether-hub: audit entry not saved: {err}");
        }
        restoring.done();
        eprintln!("labtether-hub: A backup was restored. Restart the Hub to use it.");
        self.devices.disconnect_all();
        database.db_pool().close().await;
        hold.close().await;
        if let Some(lock) = self.instance_lock.lock().await.take() {
            lock.release().await;
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use labtether_hub_db::{HubSnapshot, HubStore, MemoryStore, StoredAsset};

    use super::FleetApiState;

    /// Risk: a non-Postgres backup restore races an active fleet/group edit and leaves
    /// mixed pre- and post-restore state.
    #[tokio::test]
    async fn restore_waits_for_group_changes_lock() {
        let store: Arc<dyn HubStore> = Arc::new(MemoryStore::new());
        store
            .upsert_asset(StoredAsset {
                asset_id: "old-node".to_owned(),
                name: "old-node".to_owned(),
                status: "online".to_owned(),
                platform: "linux".to_owned(),
                ..StoredAsset::default()
            })
            .await
            .expect("seed old asset");
        let state = FleetApiState::with_store(Arc::clone(&store), "token");
        let snapshot = HubSnapshot::new(
            vec![StoredAsset {
                asset_id: "new-node".to_owned(),
                name: "new-node".to_owned(),
                status: "online".to_owned(),
                platform: "linux".to_owned(),
                ..StoredAsset::default()
            }],
            Vec::new(),
        );

        let guard = state.group_changes.lock().await;
        let restoring = state.restore_hold.begin().expect("begin restore");
        let state_clone = state.clone();
        let store_clone = Arc::clone(&store);
        let handle = tokio::spawn(async move {
            state_clone
                .restore(store_clone, snapshot, restoring, "admin")
                .await
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        let current = store.list_assets().await.expect("list assets");
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].asset_id, "old-node");

        drop(guard);
        let result = tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("restore finishes once lock drops")
            .expect("no panic")
            .expect("restore ok");
        assert!(result.restored);
        let after = store.list_assets().await.expect("list after restore");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].asset_id, "new-node");
    }
}
