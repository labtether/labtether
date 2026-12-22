//! Fleet API handlers for saved actions, update plans, and Hub backup export/restore.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_db::{HubSnapshot, HubStore, PgHold, StoreError, unix_now};

use crate::access;
use crate::http_util::listed;
use crate::pg_backing::PgHubRepos;
use crate::restore_hold::Restoring;

use super::group_edit::not_saved;
use super::models::{
    ActionStep, BackupRestoreResponse, CreateSavedActionRequest, CreateUpdatePlanRequest,
    MAX_COMMAND_LEN, MAX_DESC_LEN, MAX_LONG_NAME_LEN, MAX_NAME_LEN, MAX_PLAN_SCOPES,
    MAX_PLAN_TARGETS, MAX_SCOPE_LEN, MAX_STEPS, MAX_TARGET_LEN, SavedActionRecord,
    UpdatePlanRecord,
};
use super::validation::{normalize_unique_list, optional_trimmed, require_trimmed, validate_token};
use super::{
    ApiError, FleetApiState, MAX_BACKUP_BYTES, MAX_REQUEST_BYTES, read_json_body, require_bearer,
};

pub(super) async fn list_actions(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<SavedActionRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let guard = state
        .data
        .read()
        .map_err(|_| ApiError::internal("fleet state lock failed"))?;
    Ok(Json(guard.actions.values().cloned().collect()))
}

pub(super) async fn create_action(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<SavedActionRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateSavedActionRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let name = require_trimmed(&req.name, "action name", MAX_LONG_NAME_LEN)
        .map_err(ApiError::bad_request)?;
    let description = optional_trimmed(&req.description, "description", MAX_DESC_LEN)
        .map_err(ApiError::bad_request)?;
    if req.steps.is_empty() || req.steps.len() > MAX_STEPS {
        return Err(ApiError::bad_request(format!(
            "steps must contain between 1 and {MAX_STEPS} entries"
        )));
    }
    let mut steps = Vec::with_capacity(req.steps.len());
    for step in &req.steps {
        steps.push(ActionStep {
            name: require_trimmed(&step.name, "step name", MAX_LONG_NAME_LEN)
                .map_err(ApiError::bad_request)?,
            target: require_trimmed(&step.target, "step target", MAX_TARGET_LEN)
                .map_err(ApiError::bad_request)?,
            command: require_trimmed(&step.command, "step command", MAX_COMMAND_LEN)
                .map_err(ApiError::bad_request)?,
        });
    }

    access::require("shell:run")?;
    let targets = steps.iter().map(|step| step.target.clone()).collect();
    let _groups_stay = state.group_changes.lock().await;
    let targets = state.saved_targets(targets).await?;
    for (step, target) in steps.iter_mut().zip(targets) {
        step.target = target;
    }

    let step_count = steps.len() as u32;
    let mut seen_targets = BTreeSet::new();
    let mut targets = Vec::with_capacity(steps.len());
    for step in &steps {
        if seen_targets.insert(step.target.clone()) {
            targets.push(step.target.clone());
        }
    }

    let record = {
        let mut guard = state
            .data
            .write()
            .map_err(|_| ApiError::internal("fleet state lock failed"))?;
        let id = guard.next_prefixed_id("act");
        let record = SavedActionRecord {
            id: id.clone(),
            name,
            description,
            steps,
            step_count,
            targets,
            created_by: access::actor(),
            created_unix: unix_now(),
            last_run_id: None,
            last_run_unix: None,
            last_run_status: None,
            last_run_error: None,
        };
        guard.actions.insert(id, record.clone());
        record
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_action(pg, &record).await?;
    }
    let audit = &state.audit;
    audit
        .record("action.create", &record.id, "succeeded", &record.name)
        .await;
    Ok((StatusCode::CREATED, Json(record)))
}

/// Deletes a saved action. A run that has started goes on, and the audit log keeps its runs.
pub(super) async fn delete_action(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    // The database and the memory must not differ when the client goes away halfway.
    let work = tokio::spawn(async move { state.remove_action(&id, &actor).await });
    work.await.map_err(|_| not_saved("task stopped"))??;
    Ok(StatusCode::NO_CONTENT)
}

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
    async fn remove_action(&self, id: &str, actor: &str) -> Result<(), ApiError> {
        // No schedule can be saved for this action meanwhile.
        let _one_at_a_time = self.group_changes.lock().await;
        let (name, users) = self.read(|data| {
            let schedules = data.schedules.iter();
            let users = schedules.filter(|item| item.action_id.as_deref() == Some(id));
            let users: Vec<String> = users.map(|s| format!("schedule {}", s.name)).collect();
            (data.actions.get(id).map(|a| a.name.clone()), users)
        });
        let name = name.ok_or_else(|| ApiError::not_found("This action no longer exists."))?;
        if !users.is_empty() {
            return Err(ApiError::conflict(format!(
                "{name} is still used by {}. Delete those first.",
                listed(&users)
            ))
            .with_code("action_in_use"));
        }
        if let Some(pg) = &self.pg {
            let deleted = pg.automation.delete_saved_action(id).await;
            deleted.map_err(not_saved)?;
        }
        self.write(|data| data.actions.remove(id));
        let audit = &self.audit;
        audit
            .record_for(actor, "action.delete", id, "succeeded", &name)
            .await;
        Ok(())
    }

    /// Replaces the database. What the Hub keeps in memory is then out of date, so with
    /// PostgreSQL the Hub writes nothing more and takes no requests until it is restarted.
    async fn restore(
        &self,
        store: Arc<dyn HubStore>,
        snapshot: HubSnapshot,
        restoring: Restoring,
        actor: &str,
    ) -> Result<BackupRestoreResponse, ApiError> {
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
        let hold = PgHold::take(pg.pool()).await.map_err(|err| {
            eprintln!("labtether-hub: backup not restored: {err}");
            ApiError::unavailable("The database is busy, so nothing was restored. Try again.")
        })?;
        let database = hold.connect().await.map_err(failed)?;
        let restored = database.restore_snapshot(snapshot).await;
        restored.map_err(failed)?;
        let audit = PgHubRepos::from_store(&database);
        let saved = audit.persist_audit_entry(actor, action, "hub", "succeeded", "", unix_now());
        if let Err(err) = saved.await {
            eprintln!("labtether-hub: audit entry not saved: {err}");
        }
        restoring.done();
        eprintln!("labtether-hub: A backup was restored. Restart the Hub to use it.");
        self.devices.disconnect_all();
        database.pool().close().await;
        hold.close().await;
        Ok(answer)
    }
}
