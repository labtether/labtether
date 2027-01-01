//! Saves staged rollouts with their devices, and loads them when the Hub starts.

use std::collections::BTreeMap;
use std::sync::RwLock;

use labtether_hub_core::operations::{
    RolloutStrategy, UpdatePlan, UpdatePlanStatus, UpdatePlanner, UpdateTarget, UpdateTargetState,
};
use labtether_hub_db::pg_telemetry_ops::{PgUpdatePlanRow, PgUpdateTargetRow};
use labtether_hub_db::unix_now;

use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;

use super::{OpsControlState, is_for_agents, read_lock, write_lock};

/// Why an update that was running when the Hub stopped has no result.
pub(crate) const HUB_RESTARTED: &str = "The Hub restarted during this update.";

pub(super) async fn load(pg: &PgHubRepos, updates: &RwLock<UpdatePlanner>) -> Result<(), String> {
    let failed = |err| format!("load rollouts: {err}");
    let ops = &pg.telemetry_ops;
    // Update plans are in the same table. Only they have a progress of their own.
    let others = ops.list_update_plan_progress().await.map_err(failed)?;
    let rows = ops.list_update_plans().await.map_err(failed)?;
    let mut targets: BTreeMap<String, Vec<UpdateTarget>> = BTreeMap::new();
    for row in ops.list_update_targets().await.map_err(failed)? {
        let target = UpdateTarget {
            asset_id: row.asset_id,
            stage_index: usize::try_from(row.stage_index).unwrap_or(0),
            state: target_state(&row.state),
            summary: row.summary,
            updated_unix: row.updated_unix,
        };
        targets.entry(row.plan_id).or_default().push(target);
    }
    let mut planner = write_lock(updates);
    for row in rows {
        if others.iter().any(|other| other.plan_id == row.plan_id) {
            continue;
        }
        let devices = targets.remove(&row.plan_id).unwrap_or_default();
        let plan = plan(row, devices);
        let id = plan.plan_id.clone();
        planner.import_plan(plan);
        end_what_ran(&mut planner, &id);
    }
    Ok(())
}

/// The answers of the devices went to the Hub that was stopped.
fn end_what_ran(planner: &mut UpdatePlanner, id: &str) {
    let Some(plan) = planner.get_plan(id) else {
        return;
    };
    let runs_by_itself = is_for_agents(plan);
    let ran: Vec<String> = plan
        .targets
        .iter()
        .filter(|target| target.state == UpdateTargetState::Running)
        .map(|target| target.asset_id.clone())
        .collect();
    let now = unix_now();
    for asset_id in ran {
        let failed = UpdateTargetState::Failed;
        let _ = planner.record_target_result(id, &asset_id, failed, HUB_RESTARTED, now);
    }
    if runs_by_itself {
        // Refused for a rollout that has ended, which is what it should be.
        let _ = planner.cancel_plan(id, HUB_RESTARTED, now);
    }
}

fn target_state(word: &str) -> UpdateTargetState {
    match word {
        "running" => UpdateTargetState::Running,
        "succeeded" => UpdateTargetState::Succeeded,
        "failed" => UpdateTargetState::Failed,
        "skipped" => UpdateTargetState::Skipped,
        _ => UpdateTargetState::Pending,
    }
}

fn plan(row: PgUpdatePlanRow, targets: Vec<UpdateTarget>) -> UpdatePlan {
    UpdatePlan {
        plan_id: row.plan_id,
        name: row.name,
        strategy: match row.strategy.as_str() {
            "canary" => RolloutStrategy::Canary,
            "all_at_once" => RolloutStrategy::AllAtOnce,
            _ => RolloutStrategy::Rolling,
        },
        batch_size: usize::try_from(row.batch_size).unwrap_or(1).max(1),
        failure_threshold: usize::try_from(row.failure_threshold).unwrap_or(1).max(1),
        status: match row.status.as_str() {
            "running" => UpdatePlanStatus::Running,
            "succeeded" => UpdatePlanStatus::Succeeded,
            "halted" => UpdatePlanStatus::Halted,
            "failed" => UpdatePlanStatus::Failed,
            _ => UpdatePlanStatus::Pending,
        },
        halt_reason: row.halt_reason,
        scopes: row.scopes,
        dry_run: row.dry_run,
        created_by: row.created_by,
        targets,
        created_unix: row.created_unix,
        updated_unix: row.updated_unix,
        completed_unix: row.completed_unix,
    }
}

impl OpsControlState {
    /// Changes the rollouts, saves the one with this id and returns it.
    pub(crate) async fn change_rollout<T>(
        &self,
        plan_id: &str,
        change: impl FnOnce(&mut UpdatePlanner) -> Result<T, ApiError>,
    ) -> Result<UpdatePlan, ApiError> {
        change(&mut write_lock(&self.updates))?;
        self.save_rollout(plan_id).await
    }

    /// Whether an update of this device runs now.
    pub(crate) fn is_updating(&self, device: &str) -> bool {
        let planner = read_lock(&self.updates);
        let plans = planner.list_plans();
        let mut targets = plans.iter().flat_map(|plan| &plan.targets);
        targets.any(|t| t.asset_id == device && t.state == UpdateTargetState::Running)
    }

    /// The ids of the rollouts that are only for this device.
    pub(crate) fn rollouts_only_for(&self, device: &str) -> Vec<String> {
        let planner = read_lock(&self.updates);
        let plans = planner.list_plans();
        let only = plans.iter().filter(|plan| {
            !plan.targets.is_empty() && plan.targets.iter().all(|t| t.asset_id == device)
        });
        only.map(|plan| plan.plan_id.clone()).collect()
    }

    /// Takes a removed device out of the rollouts. The caller has deleted its rows.
    pub(crate) async fn forget_device(&self, device: &str) {
        let changed = write_lock(&self.updates).forget_asset(device, unix_now());
        for id in changed {
            let still_there = read_lock(&self.updates).get_plan(&id).is_some();
            // The place of the device went with its row. This saves how the rest stands.
            if still_there && let Err(err) = self.save_rollout(&id).await {
                eprintln!("labtether-hub: rollout {id}: {}", err.message());
            }
        }
    }

    pub(super) async fn save_rollout(&self, plan_id: &str) -> Result<UpdatePlan, ApiError> {
        let plan = read_lock(&self.updates).get_plan(plan_id).cloned();
        let plan =
            plan.ok_or_else(|| ApiError::not_found(format!("There is no rollout {plan_id}.")))?;
        if let Some(pg) = &self.pg {
            save(pg, &plan).await?;
        }
        Ok(plan)
    }
}

pub(super) async fn save(pg: &PgHubRepos, plan: &UpdatePlan) -> Result<(), ApiError> {
    let not_saved = |_| ApiError::internal("The Hub could not save this rollout.");
    let row = PgUpdatePlanRow {
        plan_id: plan.plan_id.clone(),
        name: plan.name.clone(),
        strategy: plan.strategy.as_str().to_owned(),
        batch_size: i32::try_from(plan.batch_size).unwrap_or(1).max(1),
        failure_threshold: i32::try_from(plan.failure_threshold).unwrap_or(1).max(1),
        status: plan.status.as_str().to_owned(),
        halt_reason: plan.halt_reason.clone(),
        scopes: plan.scopes.clone(),
        dry_run: plan.dry_run,
        created_by: plan.created_by.clone(),
        created_unix: plan.created_unix,
        updated_unix: plan.updated_unix,
        completed_unix: plan.completed_unix,
    };
    let targets: Vec<PgUpdateTargetRow> = plan
        .targets
        .iter()
        .map(|target| PgUpdateTargetRow {
            plan_id: plan.plan_id.clone(),
            asset_id: target.asset_id.clone(),
            stage_index: i32::try_from(target.stage_index).unwrap_or(i32::MAX),
            state: target.state.as_str().to_owned(),
            summary: target.summary.clone(),
            updated_unix: target.updated_unix,
        })
        .collect();
    let ops = &pg.telemetry_ops;
    ops.upsert_update_plan(&row).await.map_err(not_saved)?;
    ops.save_update_targets(&plan.plan_id, &targets)
        .await
        .map_err(not_saved)
}
