//! Changes the targets of saved schedules, actions and update plans, in memory and as rows
//! for the database.

use labtether_hub_db::pg_groups::PgSavedTargets;
use serde::Serialize;
use serde_json::{Value, json};

use super::FleetData;
use super::models::ActionStep;

pub(super) fn can_still_run(plan_status: &str) -> bool {
    !matches!(plan_status, "succeeded" | "failed" | "cancelled")
}

/// New targets by the id of what they belong to.
#[derive(Default)]
pub(crate) struct TargetChanges {
    schedules: Vec<(String, Vec<String>)>,
    actions: Vec<(String, Vec<ActionStep>)>,
    plans: Vec<(String, Vec<String>)>,
}

impl TargetChanges {
    /// Asks `new` for every target of what can still run. `None` leaves it as it is.
    pub(super) fn find(data: &FleetData, new: impl Fn(&str) -> Option<String>) -> Self {
        let new = |target: &String| new(target).unwrap_or_else(|| target.clone());
        let targets = |id: &String, old: &[String]| {
            let changed: Vec<String> = old.iter().map(new).collect();
            (changed != old).then(|| (id.clone(), changed))
        };
        let schedules = data.schedules.iter();
        let plans = data.update_plans.iter();
        let actions = data.actions.values().filter_map(|action| {
            let mut steps = action.steps.clone();
            for step in &mut steps {
                step.target = new(&step.target);
            }
            (steps != action.steps).then(|| (action.id.clone(), steps))
        });
        Self {
            schedules: schedules
                .filter_map(|item| targets(&item.id, &item.targets))
                .collect(),
            actions: actions.collect(),
            plans: plans
                .filter(|plan| can_still_run(&plan.status))
                .filter_map(|plan| targets(&plan.id, &plan.targets))
                .collect(),
        }
    }

    /// Takes `device` out of what can still run. `gone` stands for it where nothing else would
    /// be left: an action stops at that step, and a schedule without a device says why it did
    /// not run.
    pub(super) fn without(data: &FleetData, device: &str, gone: &str) -> Self {
        let mut changes = Self::find(data, |target| (target == device).then(|| gone.to_owned()));
        for (_, targets) in changes.schedules.iter_mut().chain(&mut changes.plans) {
            if targets.iter().any(|target| target != gone) {
                targets.retain(|target| target != gone);
            }
        }
        changes
    }

    pub(super) fn is_empty(&self) -> bool {
        self.schedules.is_empty() && self.actions.is_empty() && self.plans.is_empty()
    }

    pub(crate) fn rows(&self) -> PgSavedTargets {
        PgSavedTargets {
            schedule_targets: rows(&self.schedules),
            action_steps: rows(&self.actions),
            plan_targets: rows(&self.plans),
        }
    }

    pub(super) fn schedule_ids(&self) -> Vec<String> {
        self.schedules.iter().map(|(id, _)| id.clone()).collect()
    }

    pub(super) fn apply(self, data: &mut FleetData) {
        for (id, targets) in self.schedules {
            if let Some(item) = data.schedules.iter_mut().find(|item| item.id == id) {
                item.targets = targets;
            }
        }
        for (id, targets) in self.plans {
            if let Some(plan) = data.update_plans.iter_mut().find(|plan| plan.id == id) {
                plan.targets = targets;
            }
        }
        for (id, steps) in self.actions {
            if let Some(action) = data.actions.get_mut(&id) {
                action.targets.clear();
                for step in &steps {
                    if !action.targets.contains(&step.target) {
                        action.targets.push(step.target.clone());
                    }
                }
                action.steps = steps;
            }
        }
    }
}

fn rows<T: Serialize>(items: &[(String, T)]) -> Vec<(String, Value)> {
    items
        .iter()
        .map(|(id, value)| (id.clone(), json!(value)))
        .collect()
}
