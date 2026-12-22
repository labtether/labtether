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
use tokio::task::JoinSet;

use crate::access;
use crate::http_util::finish_or_continue;

use super::models::{
    AdvanceRolloutRequest, CreateRolloutRequest, MAX_REQUEST_BYTES, MAX_ROLLOUT_SCOPES,
    MAX_ROLLOUT_TARGETS, MAX_SUMMARY_BYTES, RolloutTargetOutcome,
};
use super::{
    ApiError, OpsControlState, map_operations_error, read_json_body, read_lock,
    read_optional_json_body, require_asset_id, require_bearer, write_lock,
};

/// What a rollout updates when it is made here: the packages of the system.
const PACKAGE_SCOPES: [&str; 4] = ["os", "os_packages", "packages", "system"];
/// What a rollout of [`crate::agent_updates`] updates. It runs by itself, step after step.
pub(crate) const AGENT_SCOPE: &str = "agent";

pub(crate) fn is_for_agents(plan: &UpdatePlan) -> bool {
    plan.scopes.iter().any(|scope| scope == AGENT_SCOPE)
}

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
    let is_package = |scope: &&String| {
        let scope = scope.trim().to_ascii_lowercase();
        PACKAGE_SCOPES.contains(&scope.as_str())
    };
    if let Some(scope) = req.scopes.iter().find(|scope| !is_package(scope)) {
        return Err(ApiError::bad_request(if scope.trim() == AGENT_SCOPE {
            "Agents are updated under Settings, not with a rollout made here.".to_owned()
        } else {
            format!("A rollout can only update system packages, not {scope}.")
        }));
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
        created_by: access::actor(),
    };

    let plan = {
        let mut updates = write_lock(&state.updates);
        updates
            .create_plan(create_req, unix_now())
            .map_err(map_operations_error)?
            .clone()
    };
    let plan = state.save_rollout(&plan.plan_id).await?;
    let audit = &state.audit;
    audit
        .record("rollout.create", &plan.plan_id, "succeeded", &plan.name)
        .await;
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
    let (assets, dry_run, for_agents) = {
        let updates = read_lock(&state.updates);
        let assets = updates
            .next_stage_assets(plan_key)
            .map_err(map_operations_error)?;
        let plan = updates.get_plan(plan_key);
        (
            assets,
            plan.is_some_and(|plan| plan.dry_run),
            plan.is_some_and(is_for_agents),
        )
    };
    if for_agents {
        return Err(ApiError::conflict(
            "This rollout goes on by itself, step after step.",
        ));
    }
    // A result of a real update comes from the device and from nobody else.
    if !dry_run && !normalized_outcomes.is_empty() {
        return Err(ApiError::conflict(
            "Results can be sent only for a dry run. The devices report the others.",
        ));
    }
    if normalized_outcomes.is_empty() && !assets.is_empty() && !dry_run {
        return update_stage(state, plan_key, assets).await.map(Json);
    }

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
    let updated = state.save_rollout(&updated.plan_id).await?;
    let audit = &state.audit;
    audit
        .record("rollout.advance", plan_key, "succeeded", &updated.name)
        .await;
    Ok(Json(updated))
}

/// Sends the update to every device of a stage and records each answer.
///
/// Answers with the plan as it is when the devices need longer than a request may last.
async fn update_stage(
    state: OpsControlState,
    plan_key: &str,
    assets: Vec<String>,
) -> Result<UpdatePlan, ApiError> {
    if !assets.iter().any(|id| state.devices.is_connected(id)) {
        return Err(ApiError::conflict(match assets.as_slice() {
            [only] => format!("{only} is not connected."),
            _ => "None of the next devices is connected.".to_owned(),
        }));
    }
    state.fleet.check_updates_allowed(&assets)?;
    let names = assets.join(", ");
    {
        let mut updates = write_lock(&state.updates);
        for asset_id in &assets {
            updates
                .start_target(plan_key, asset_id, unix_now())
                .map_err(map_operations_error)?;
        }
    }
    let plan_id = plan_key.to_owned();
    let ops = state.clone();
    let actor = access::actor();
    let work = async move {
        let audit = &ops.audit;
        audit
            .record_for(&actor, "rollout.advance", &plan_id, "started", &names)
            .await;
        let mut running = JoinSet::new();
        for asset_id in assets {
            let devices = ops.devices.clone();
            running.spawn(async move {
                let result = devices
                    .run(&asset_id, "install its updates", "sysop.packages.update:")
                    .await;
                (asset_id, result.err().map(|err| err.to_string()))
            });
        }
        while let Some(Ok((asset_id, error))) = running.join_next().await {
            let (next, word) = match error {
                None => (UpdateTargetState::Succeeded, "succeeded"),
                Some(_) => (UpdateTargetState::Failed, "failed"),
            };
            let detail = error.unwrap_or_default();
            write_lock(&ops.updates)
                .record_target_result(&plan_id, &asset_id, next, &detail, unix_now())
                .map_err(map_operations_error)?;
            let audit = &ops.audit;
            audit
                .record_for(&actor, "packages.update", &asset_id, word, &detail)
                .await;
        }
        ops.save_rollout(&plan_id).await
    };
    match finish_or_continue(work).await? {
        Some(result) => result,
        None => state.save_rollout(plan_key).await,
    }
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
