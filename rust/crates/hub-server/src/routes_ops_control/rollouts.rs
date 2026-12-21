//! Handlers and stage-transition validation for staged update rollouts.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_core::operations::{
    CreateUpdatePlanRequest, UpdatePlan, UpdatePlanStatus, UpdatePlanner, UpdateTargetState,
};
use labtether_hub_db::unix_now;

use super::models::{
    AdvanceRolloutRequest, CreateRolloutRequest, MAX_REQUEST_BYTES, MAX_ROLLOUT_SCOPES,
    MAX_ROLLOUT_TARGETS, MAX_SUMMARY_BYTES, RolloutTargetOutcome,
};
use super::{
    ApiError, DEFAULT_ACTOR_ID, OpsControlState, map_operations_error, read_json_body, read_lock,
    read_optional_json_body, require_asset_id, require_bearer, write_lock,
};

pub(super) async fn create_rollout(
    State(state): State<OpsControlState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<UpdatePlan>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateRolloutRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    if req.target_assets.len() > MAX_ROLLOUT_TARGETS {
        return Err(ApiError::bad_request(format!(
            "target_assets must not exceed {MAX_ROLLOUT_TARGETS} entries"
        )));
    }
    if req.scopes.len() > MAX_ROLLOUT_SCOPES {
        return Err(ApiError::bad_request(format!(
            "scopes must not exceed {MAX_ROLLOUT_SCOPES} entries"
        )));
    }
    let create_req = CreateUpdatePlanRequest {
        plan_id: req.plan_id,
        name: req.name,
        strategy: req.strategy,
        target_assets: req.target_assets,
        batch_size: req.batch_size,
        failure_threshold: req.failure_threshold,
        scopes: req.scopes,
        dry_run: req.dry_run,
        created_by: DEFAULT_ACTOR_ID.to_owned(),
    };

    let plan = {
        let mut updates = write_lock(&state.updates);
        updates
            .create_plan(create_req, unix_now())
            .map_err(map_operations_error)?
            .clone()
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_rollout_plan(pg, &plan).await?;
    }
    Ok((StatusCode::CREATED, Json(plan)))
}

pub(super) async fn list_rollouts(
    State(state): State<OpsControlState>,
    headers: HeaderMap,
) -> Result<Json<Vec<UpdatePlan>>, ApiError> {
    require_bearer(&state, &headers)?;
    let plans = read_lock(&state.updates)
        .list_plans()
        .into_iter()
        .cloned()
        .collect();
    Ok(Json(plans))
}

pub(super) async fn advance_rollout(
    State(state): State<OpsControlState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<UpdatePlan>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: AdvanceRolloutRequest = read_optional_json_body(body, MAX_REQUEST_BYTES).await?;
    let normalized_outcomes = validate_rollout_outcomes(&req.outcomes)?;
    let now = unix_now();
    let plan_key = plan_id.trim();

    let updated = {
        let mut updates = write_lock(&state.updates);
        let (is_terminal, earliest_stage, target_states) = {
            let plan = updates
                .get_plan(plan_key)
                .ok_or_else(|| ApiError::not_found(format!("record not found: {plan_key}")))?;
            let terminal = matches!(
                plan.status,
                UpdatePlanStatus::Succeeded | UpdatePlanStatus::Halted | UpdatePlanStatus::Failed
            );
            let earliest = plan
                .targets
                .iter()
                .filter(|t| {
                    matches!(
                        t.state,
                        UpdateTargetState::Pending | UpdateTargetState::Running
                    )
                })
                .map(|t| t.stage_index)
                .min();
            let states: BTreeMap<String, (usize, UpdateTargetState)> = plan
                .targets
                .iter()
                .map(|t| (t.asset_id.clone(), (t.stage_index, t.state)))
                .collect();
            (terminal, earliest, states)
        };

        if normalized_outcomes.is_empty() {
            let next_assets = updates
                .next_stage_assets(plan_key)
                .map_err(map_operations_error)?;
            for asset_id in next_assets {
                updates
                    .start_target(plan_key, &asset_id, now)
                    .map_err(map_operations_error)?;
            }
        } else {
            precheck_rollout_transitions(
                &normalized_outcomes,
                is_terminal,
                earliest_stage,
                &target_states,
            )?;
            apply_rollout_outcomes(&mut updates, plan_key, &normalized_outcomes, now)?;
        }

        updates
            .get_plan(plan_key)
            .cloned()
            .ok_or_else(|| ApiError::not_found(format!("record not found: {plan_key}")))?
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_rollout_plan(pg, &updated).await?;
    }
    Ok(Json(updated))
}

fn validate_rollout_outcomes(
    outcomes: &[RolloutTargetOutcome],
) -> Result<Vec<(String, UpdateTargetState, &str)>, ApiError> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(outcomes.len());
    for outcome in outcomes {
        if !matches!(
            outcome.state,
            UpdateTargetState::Succeeded | UpdateTargetState::Failed | UpdateTargetState::Skipped
        ) {
            return Err(ApiError::bad_request(
                "outcome state must be succeeded, failed, or skipped",
            ));
        }
        let asset_id = require_asset_id(&outcome.asset_id)?;
        if !seen.insert(asset_id.clone()) {
            return Err(ApiError::bad_request(
                "duplicate asset_id in rollout outcomes",
            ));
        }
        if outcome.summary.len() > MAX_SUMMARY_BYTES {
            return Err(ApiError::bad_request(
                "outcome summary exceeds maximum allowed length",
            ));
        }
        out.push((asset_id, outcome.state, outcome.summary.as_str()));
    }
    Ok(out)
}

fn precheck_rollout_transitions(
    outcomes: &[(String, UpdateTargetState, &str)],
    is_terminal: bool,
    earliest_stage: Option<usize>,
    target_states: &BTreeMap<String, (usize, UpdateTargetState)>,
) -> Result<(), ApiError> {
    for (asset_id, next_state, _) in outcomes {
        let Some((stage_index, current)) = target_states.get(asset_id) else {
            return Err(ApiError::not_found(format!("record not found: {asset_id}")));
        };
        if *next_state != UpdateTargetState::Skipped && *current == UpdateTargetState::Pending {
            if is_terminal {
                return Err(ApiError::conflict(
                    "cannot advance a target in a completed or halted rollout",
                ));
            }
            if let Some(stage) = earliest_stage
                && *stage_index > stage
            {
                return Err(ApiError::conflict(format!(
                    "invalid state transition from stage_{stage} to stage_{stage_index}"
                )));
            }
        } else if *current != UpdateTargetState::Running
            && !(*current == UpdateTargetState::Pending
                && *next_state == UpdateTargetState::Skipped)
        {
            return Err(ApiError::conflict(format!(
                "invalid state transition from {} to {}",
                current.as_str(),
                next_state.as_str()
            )));
        }
    }
    Ok(())
}

fn apply_rollout_outcomes(
    updates: &mut UpdatePlanner,
    plan_key: &str,
    outcomes: &[(String, UpdateTargetState, &str)],
    now: i64,
) -> Result<(), ApiError> {
    for (asset_id, next_state, summary) in outcomes {
        let current_state = updates
            .get_plan(plan_key)
            .and_then(|plan| plan.targets.iter().find(|t| t.asset_id == *asset_id))
            .map(|target| target.state);
        let current_status = updates.get_plan(plan_key).map(|plan| plan.status);
        if current_state == Some(UpdateTargetState::Pending)
            && *next_state != UpdateTargetState::Skipped
        {
            if current_status == Some(UpdatePlanStatus::Halted) {
                continue;
            }
            updates
                .start_target(plan_key, asset_id, now)
                .map_err(map_operations_error)?;
        }
        // An earlier outcome in this batch may have hit the failure threshold and auto-skipped
        // remaining pending targets.
        if current_state == Some(UpdateTargetState::Skipped)
            && current_status == Some(UpdatePlanStatus::Halted)
        {
            continue;
        }
        updates
            .record_target_result(plan_key, asset_id, *next_state, summary, now)
            .map_err(map_operations_error)?;
    }
    Ok(())
}
