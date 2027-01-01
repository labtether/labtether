//! Staged update rollout planning with automatic halt on failure threshold.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{OperationsError, normalize_asset_id, normalize_non_empty};

const DEFAULT_UPDATE_SCOPE: &str = "os_packages";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutStrategy {
    Canary,
    Rolling,
    AllAtOnce,
}

impl RolloutStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Canary => "canary",
            Self::Rolling => "rolling",
            Self::AllAtOnce => "all_at_once",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateTargetState {
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
}

impl UpdateTargetState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePlanStatus {
    Pending,
    Running,
    Succeeded,
    Halted,
    Failed,
}

impl UpdatePlanStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Halted => "halted",
            Self::Failed => "failed",
        }
    }

    fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Halted | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateUpdatePlanRequest {
    pub plan_id: String,
    pub name: String,
    pub strategy: RolloutStrategy,
    pub target_assets: Vec<String>,
    pub batch_size: usize,
    pub failure_threshold: usize,
    pub scopes: Vec<String>,
    pub dry_run: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTarget {
    pub asset_id: String,
    pub stage_index: usize,
    pub state: UpdateTargetState,
    pub summary: String,
    pub updated_unix: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTargetCounts {
    pub pending: usize,
    pub running: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePlan {
    pub plan_id: String,
    pub name: String,
    pub strategy: RolloutStrategy,
    pub batch_size: usize,
    pub failure_threshold: usize,
    pub status: UpdatePlanStatus,
    pub halt_reason: String,
    pub scopes: Vec<String>,
    pub dry_run: bool,
    pub created_by: String,
    pub targets: Vec<UpdateTarget>,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub completed_unix: Option<i64>,
}

impl UpdatePlan {
    pub fn counts(&self) -> UpdateTargetCounts {
        let mut counts = UpdateTargetCounts::default();
        for target in &self.targets {
            match target.state {
                UpdateTargetState::Pending => counts.pending += 1,
                UpdateTargetState::Running => counts.running += 1,
                UpdateTargetState::Succeeded => counts.succeeded += 1,
                UpdateTargetState::Failed => counts.failed += 1,
                UpdateTargetState::Skipped => counts.skipped += 1,
            }
        }
        counts
    }

    pub fn targets_in_stage(&self, stage_index: usize) -> Vec<&UpdateTarget> {
        self.targets
            .iter()
            .filter(|target| target.stage_index == stage_index)
            .collect()
    }

    fn earliest_incomplete_stage(&self) -> Option<usize> {
        self.targets
            .iter()
            .filter(|target| {
                matches!(
                    target.state,
                    UpdateTargetState::Pending | UpdateTargetState::Running
                )
            })
            .map(|target| target.stage_index)
            .min()
    }
}

/// Manages staged rollout plans and halts automatically on failure thresholds.
#[derive(Debug, Default)]
pub struct UpdatePlanner {
    pub(super) plans: BTreeMap<String, UpdatePlan>,
}

impl UpdatePlanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_plan(
        &mut self,
        req: CreateUpdatePlanRequest,
        now_unix: i64,
    ) -> Result<&UpdatePlan, OperationsError> {
        let plan_id = normalize_non_empty("plan_id", &req.plan_id)?;
        if self.plans.contains_key(&plan_id) {
            return Err(OperationsError::Conflict(plan_id));
        }
        let name = normalize_non_empty("name", &req.name)?;
        if req.batch_size == 0 {
            return Err(OperationsError::InvalidInput(
                "batch_size must be at least 1".to_owned(),
            ));
        }
        if req.failure_threshold == 0 {
            return Err(OperationsError::InvalidInput(
                "failure_threshold must be at least 1".to_owned(),
            ));
        }
        let assets = normalize_unique_assets(&req.target_assets)?;
        let scopes = normalize_scopes(&req.scopes)?;
        let created_by = req.created_by.trim().to_owned();

        let targets = assets
            .into_iter()
            .enumerate()
            .map(|(index, asset_id)| UpdateTarget {
                asset_id,
                stage_index: stage_for_index(req.strategy, req.batch_size, index),
                state: UpdateTargetState::Pending,
                summary: String::new(),
                updated_unix: now_unix,
            })
            .collect();

        let plan = UpdatePlan {
            plan_id: plan_id.clone(),
            name,
            strategy: req.strategy,
            batch_size: req.batch_size,
            failure_threshold: req.failure_threshold,
            status: UpdatePlanStatus::Pending,
            halt_reason: String::new(),
            scopes,
            dry_run: req.dry_run,
            created_by,
            targets,
            created_unix: now_unix,
            updated_unix: now_unix,
            completed_unix: None,
        };
        self.plans.insert(plan_id.clone(), plan);
        Ok(&self.plans[&plan_id])
    }

    pub fn get_plan(&self, plan_id: &str) -> Option<&UpdatePlan> {
        self.plans.get(plan_id.trim())
    }

    pub fn list_plans(&self) -> Vec<&UpdatePlan> {
        self.plans.values().collect()
    }

    /// Hydrates a persisted update plan record into the planner.
    pub fn import_plan(&mut self, plan: UpdatePlan) {
        self.plans.insert(plan.plan_id.clone(), plan);
    }

    /// Halts/cancels an update plan, marking remaining pending targets as skipped.
    pub fn cancel_plan(
        &mut self,
        plan_id: &str,
        reason: &str,
        now_unix: i64,
    ) -> Result<&UpdatePlan, OperationsError> {
        let key = plan_id.trim().to_owned();
        let plan = self
            .plans
            .get_mut(&key)
            .ok_or_else(|| OperationsError::NotFound(key.clone()))?;
        if plan.status.is_terminal() {
            return Err(OperationsError::InvalidTransition {
                from: plan.status.as_str().to_owned(),
                to: UpdatePlanStatus::Halted.as_str().to_owned(),
            });
        }
        for target in &mut plan.targets {
            if matches!(
                target.state,
                UpdateTargetState::Pending | UpdateTargetState::Running
            ) {
                target.state = UpdateTargetState::Skipped;
                target.updated_unix = now_unix;
            }
        }
        plan.status = UpdatePlanStatus::Halted;
        plan.halt_reason = if reason.trim().is_empty() {
            "cancelled".to_owned()
        } else {
            reason.trim().to_owned()
        };
        plan.updated_unix = now_unix;
        plan.completed_unix = Some(now_unix);
        Ok(plan)
    }

    /// Ends a plan early: what runs goes on to its result, and nothing else is started.
    pub fn stop_plan(
        &mut self,
        plan_id: &str,
        reason: &str,
        now_unix: i64,
    ) -> Result<&UpdatePlan, OperationsError> {
        let key = plan_id.trim();
        let running = |target: &UpdateTarget| target.state == UpdateTargetState::Running;
        let known = self.plans.get(key).into_iter();
        let running: Vec<String> = known
            .flat_map(|plan| plan.targets.iter().filter(|target| running(target)))
            .map(|target| target.asset_id.clone())
            .collect();
        self.cancel_plan(key, reason, now_unix)?;
        let plan = self
            .plans
            .get_mut(key)
            .ok_or_else(|| OperationsError::NotFound(key.to_owned()))?;
        for target in &mut plan.targets {
            if running.contains(&target.asset_id) {
                target.state = UpdateTargetState::Running;
            }
        }
        Ok(plan)
    }

    /// Removes a non-running update plan from the planner.
    pub fn delete_plan(&mut self, plan_id: &str) -> Result<UpdatePlan, OperationsError> {
        let key = plan_id.trim();
        let Some(plan) = self.plans.get(key) else {
            return Err(OperationsError::NotFound(key.to_owned()));
        };
        if plan.status == UpdatePlanStatus::Running {
            return Err(OperationsError::Conflict(
                "cannot delete a running update plan".to_owned(),
            ));
        }
        self.plans
            .remove(key)
            .ok_or_else(|| OperationsError::NotFound(key.to_owned()))
    }

    /// Returns pending asset IDs in the earliest incomplete stage when no target
    /// from an earlier stage is still pending or running.
    pub fn next_stage_assets(&self, plan_id: &str) -> Result<Vec<String>, OperationsError> {
        let plan = self
            .plans
            .get(plan_id.trim())
            .ok_or_else(|| OperationsError::NotFound(plan_id.trim().to_owned()))?;
        if plan.status.is_terminal() {
            return Ok(Vec::new());
        }
        let Some(stage) = plan.earliest_incomplete_stage() else {
            return Ok(Vec::new());
        };
        Ok(plan
            .targets
            .iter()
            .filter(|target| {
                target.stage_index == stage && target.state == UpdateTargetState::Pending
            })
            .map(|target| target.asset_id.clone())
            .collect())
    }

    pub fn start_target(
        &mut self,
        plan_id: &str,
        asset_id: &str,
        now_unix: i64,
    ) -> Result<&UpdateTarget, OperationsError> {
        let key = plan_id.trim().to_owned();
        let normalized_asset = normalize_asset_id(asset_id)?;
        let plan = self
            .plans
            .get_mut(&key)
            .ok_or_else(|| OperationsError::NotFound(key.clone()))?;
        if plan.status.is_terminal() {
            return Err(OperationsError::InvalidTransition {
                from: plan.status.as_str().to_owned(),
                to: UpdateTargetState::Running.as_str().to_owned(),
            });
        }
        let active_stage = plan.earliest_incomplete_stage();
        let Some(target_idx) = plan
            .targets
            .iter()
            .position(|entry| entry.asset_id == normalized_asset)
        else {
            return Err(OperationsError::NotFound(normalized_asset));
        };
        let target_stage = plan.targets[target_idx].stage_index;
        if let Some(stage) = active_stage
            && target_stage > stage
        {
            return Err(OperationsError::InvalidTransition {
                from: format!("stage_{stage}"),
                to: format!("stage_{target_stage}"),
            });
        }
        let current = plan.targets[target_idx].state;
        if current != UpdateTargetState::Pending {
            return Err(OperationsError::InvalidTransition {
                from: current.as_str().to_owned(),
                to: UpdateTargetState::Running.as_str().to_owned(),
            });
        }

        plan.status = UpdatePlanStatus::Running;
        plan.updated_unix = now_unix;
        let target = &mut plan.targets[target_idx];
        target.state = UpdateTargetState::Running;
        target.updated_unix = now_unix;
        Ok(target)
    }

    pub fn record_target_result(
        &mut self,
        plan_id: &str,
        asset_id: &str,
        state: UpdateTargetState,
        summary: &str,
        now_unix: i64,
    ) -> Result<&UpdatePlan, OperationsError> {
        if !matches!(
            state,
            UpdateTargetState::Succeeded | UpdateTargetState::Failed | UpdateTargetState::Skipped
        ) {
            return Err(OperationsError::InvalidInput(
                "target result must be succeeded, failed, or skipped".to_owned(),
            ));
        }

        let key = plan_id.trim().to_owned();
        let normalized_asset = normalize_asset_id(asset_id)?;
        let plan = self
            .plans
            .get_mut(&key)
            .ok_or_else(|| OperationsError::NotFound(key.clone()))?;
        let Some(target) = plan
            .targets
            .iter_mut()
            .find(|entry| entry.asset_id == normalized_asset)
        else {
            return Err(OperationsError::NotFound(normalized_asset));
        };

        let allowed = matches!(
            (target.state, state),
            (
                UpdateTargetState::Running,
                UpdateTargetState::Succeeded
                    | UpdateTargetState::Failed
                    | UpdateTargetState::Skipped
            ) | (UpdateTargetState::Pending, UpdateTargetState::Skipped)
        );
        if !allowed {
            return Err(OperationsError::InvalidTransition {
                from: target.state.as_str().to_owned(),
                to: state.as_str().to_owned(),
            });
        }

        target.state = state;
        target.summary = summary.trim().to_owned();
        target.updated_unix = now_unix;
        plan.updated_unix = now_unix;

        let counts = plan.counts();
        if counts.failed >= plan.failure_threshold && plan.status != UpdatePlanStatus::Halted {
            plan.status = UpdatePlanStatus::Halted;
            plan.halt_reason = format!(
                "Failure threshold reached ({}/{})",
                counts.failed, plan.failure_threshold
            );
            plan.completed_unix = Some(now_unix);
            for pending in &mut plan.targets {
                if pending.state == UpdateTargetState::Pending {
                    pending.state = UpdateTargetState::Skipped;
                    pending.summary = "Skipped after rollout halted".to_owned();
                    pending.updated_unix = now_unix;
                }
            }
        } else if plan.status != UpdatePlanStatus::Halted
            && counts.pending == 0
            && counts.running == 0
        {
            plan.status = if counts.failed > 0 {
                UpdatePlanStatus::Failed
            } else {
                UpdatePlanStatus::Succeeded
            };
            plan.completed_unix = Some(now_unix);
        }

        Ok(plan)
    }
}

fn stage_for_index(strategy: RolloutStrategy, batch_size: usize, index: usize) -> usize {
    match strategy {
        RolloutStrategy::AllAtOnce => 0,
        RolloutStrategy::Rolling => index / batch_size,
        RolloutStrategy::Canary => {
            if index == 0 {
                0
            } else {
                1 + (index - 1) / batch_size
            }
        }
    }
}

fn normalize_unique_assets(raw_assets: &[String]) -> Result<Vec<String>, OperationsError> {
    if raw_assets.is_empty() {
        return Err(OperationsError::InvalidInput(
            "at least one target asset is required".to_owned(),
        ));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(raw_assets.len());
    for raw in raw_assets {
        let normalized = normalize_asset_id(raw)?;
        if seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    Ok(out)
}

fn normalize_scopes(raw_scopes: &[String]) -> Result<Vec<String>, OperationsError> {
    if raw_scopes.is_empty() {
        return Ok(vec![DEFAULT_UPDATE_SCOPE.to_owned()]);
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(raw_scopes.len());
    for raw in raw_scopes {
        let scope = normalize_non_empty("scope", raw)?.to_ascii_lowercase();
        if seen.insert(scope.clone()) {
            out.push(scope);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
