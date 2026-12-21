//! Fleet API handlers for saved actions, schedules, webhooks, update plans,
//! and Hub backup export/restore.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_db::{HubSnapshot, StoreError, unix_now};

use super::models::{
    ActionRunRecord, ActionStep, BackupRestoreResponse, CreateSavedActionRequest,
    CreateScheduleRequest, CreateUpdatePlanRequest, CreateWebhookRequest, GroupRecord,
    MAX_COMMAND_LEN, MAX_DESC_LEN, MAX_ID_LEN, MAX_LONG_NAME_LEN, MAX_NAME_LEN, MAX_PLAN_SCOPES,
    MAX_PLAN_TARGETS, MAX_SCHEDULE_TARGETS, MAX_SCOPE_LEN, MAX_SECRET_LEN, MAX_STEPS,
    MAX_TARGET_LEN, SavedActionRecord, ScheduleRecord, UpdatePlanRecord, WebhookRecord,
};
use super::validation::{
    normalize_events, normalize_unique_list, optional_trimmed, require_trimmed, validate_cron_expr,
    validate_http_url, validate_token,
};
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
            created_by: "api-token".to_owned(),
            created_unix: unix_now(),
            last_run_id: None,
            last_run_unix: None,
        };
        guard.actions.insert(id, record.clone());
        record
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_action(pg, &record).await?;
    }
    Ok((StatusCode::CREATED, Json(record)))
}

pub(super) async fn run_action(
    State(state): State<FleetApiState>,
    Path(action_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ActionRunRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let now = unix_now();
    let mut guard = state
        .data
        .write()
        .map_err(|_| ApiError::internal("fleet state lock failed"))?;
    let (targets, step_count) = match guard.actions.get(&action_id) {
        Some(action) => (
            action
                .steps
                .iter()
                .map(|s| s.target.clone())
                .collect::<Vec<_>>(),
            action.steps.len(),
        ),
        None => {
            return Err(ApiError::not_found(format!(
                "action '{action_id}' not found"
            )));
        }
    };
    if let Some(group_name) = find_blocking_group(&guard.groups, &targets, now) {
        return Err(ApiError::conflict(format!(
            "action blocked by active maintenance window on group '{group_name}'"
        )));
    }
    let run = ActionRunRecord {
        id: guard.next_prefixed_id("run"),
        action_id: action_id.clone(),
        status: "queued".to_owned(),
        step_count,
        created_unix: now,
    };
    guard.action_runs.push(run.clone());
    if let Some(action) = guard.actions.get_mut(&action_id) {
        action.last_run_id = Some(run.id.clone());
        action.last_run_unix = Some(now);
    }
    Ok(Json(run))
}

fn find_blocking_group<'a>(
    groups: &'a BTreeMap<String, GroupRecord>,
    targets: &[String],
    now: i64,
) -> Option<&'a str> {
    groups.values().find_map(|group| {
        let applies = targets
            .iter()
            .any(|target| target == &group.id || group.asset_ids.contains(target));
        let blocks = group
            .maintenance_windows
            .iter()
            .any(|w| w.block_actions && w.start_unix <= now && now < w.end_unix);
        (applies && blocks).then_some(group.name.as_str())
    })
}

pub(super) async fn list_schedules(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ScheduleRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let guard = state
        .data
        .read()
        .map_err(|_| ApiError::internal("fleet state lock failed"))?;
    Ok(Json(guard.schedules.clone()))
}

pub(super) async fn create_schedule(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ScheduleRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateScheduleRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let name = require_trimmed(&req.name, "schedule name", MAX_LONG_NAME_LEN)
        .map_err(ApiError::bad_request)?;
    let cron_expr = validate_cron_expr(&req.cron_expr).map_err(ApiError::bad_request)?;
    let command = optional_trimmed(&req.command, "command", MAX_COMMAND_LEN)
        .map_err(ApiError::bad_request)?;
    let action_id = match req.action_id {
        Some(raw) => {
            Some(require_trimmed(&raw, "action_id", MAX_ID_LEN).map_err(ApiError::bad_request)?)
        }
        None => None,
    };
    if command.is_empty() && action_id.is_none() {
        return Err(ApiError::bad_request("command or action_id is required"));
    }
    let targets = normalize_unique_list(
        &req.targets,
        "targets",
        MAX_SCHEDULE_TARGETS,
        MAX_TARGET_LEN,
        false,
    )
    .map_err(ApiError::bad_request)?;
    if action_id.is_none() && targets.is_empty() {
        return Err(ApiError::bad_request(
            "at least one target is required when action_id is omitted",
        ));
    }

    let record = {
        let mut guard = state
            .data
            .write()
            .map_err(|_| ApiError::internal("fleet state lock failed"))?;
        let record = ScheduleRecord {
            id: guard.next_prefixed_id("sch"),
            name,
            cron_expr,
            command,
            action_id,
            targets,
            enabled: req.enabled,
            created_unix: unix_now(),
        };
        guard.schedules.push(record.clone());
        record
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_schedule(pg, &record).await?;
    }
    if let Some(live_schedules) = &state.live_schedules {
        let mut mgr = live_schedules.write().await;
        let _ = mgr.create(
            labtether_hub_core::automation::CreateScheduleRequest {
                id: record.id.clone(),
                name: record.name.clone(),
                spec: labtether_hub_core::automation::ScheduleSpec::Cron(record.cron_expr.clone()),
                action_id: record.action_id.clone(),
                command: record.command.clone(),
                targets: record.targets.clone(),
                group_id: None,
                enabled: record.enabled,
                created_by: "api-token".to_owned(),
            },
            record.created_unix,
        );
    }
    Ok((StatusCode::CREATED, Json(record)))
}

pub(super) async fn list_webhooks(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<WebhookRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let guard = state
        .data
        .read()
        .map_err(|_| ApiError::internal("fleet state lock failed"))?;
    Ok(Json(guard.webhooks.clone()))
}

pub(super) async fn create_webhook(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<WebhookRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateWebhookRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let name =
        require_trimmed(&req.name, "webhook name", MAX_NAME_LEN).map_err(ApiError::bad_request)?;
    let url = validate_http_url(&req.url).map_err(ApiError::bad_request)?;
    let events = normalize_events(&req.events).map_err(ApiError::bad_request)?;
    if req.secret.len() > MAX_SECRET_LEN {
        return Err(ApiError::bad_request(format!(
            "secret exceeds {MAX_SECRET_LEN} characters"
        )));
    }

    let record = {
        let mut guard = state
            .data
            .write()
            .map_err(|_| ApiError::internal("fleet state lock failed"))?;
        let record = WebhookRecord {
            id: guard.next_prefixed_id("wh"),
            name,
            url,
            events,
            has_secret: !req.secret.is_empty(),
            enabled: req.enabled,
            created_by: "api-token".to_owned(),
            created_unix: unix_now(),
        };
        guard.webhooks.push(record.clone());
        record
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_webhook(pg, &record, &req.secret).await?;
    }
    Ok((StatusCode::CREATED, Json(record)))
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
        };
        guard.update_plans.push(record.clone());
        record
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_update_plan(pg, &record).await?;
    }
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
    let assets = snapshot.assets.len();
    let alerts = snapshot.alerts.len();
    store
        .restore_snapshot(snapshot)
        .await
        .map_err(|err| match err {
            StoreError::InvalidSnapshot(_) => ApiError::bad_request(err.to_string()),
            other => ApiError::internal(other.to_string()),
        })?;
    Ok(Json(BackupRestoreResponse {
        restored: true,
        assets,
        alerts,
    }))
}
