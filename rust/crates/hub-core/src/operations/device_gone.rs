//! Takes a removed device out of the update plans.

use super::{UpdatePlan, UpdatePlanner, UpdateTargetState};

impl UpdatePlanner {
    /// Takes a removed device out of every plan. An open plan goes on with the others, and a
    /// plan that has no other device goes away. Returns the ids of the plans that changed.
    pub fn forget_asset(&mut self, asset_id: &str, now_unix: i64) -> Vec<String> {
        let named = |plan: &UpdatePlan| plan.targets.iter().any(|t| t.asset_id == asset_id);
        let plans = self.plans.values().filter(|plan| named(plan));
        let ids: Vec<String> = plans.map(|plan| plan.plan_id.clone()).collect();
        for id in &ids {
            // Refused for a target that has its result already.
            let skipped = UpdateTargetState::Skipped;
            let _ = self.record_target_result(id, asset_id, skipped, "", now_unix);
            if let Some(plan) = self.plans.get_mut(id) {
                plan.targets.retain(|target| target.asset_id != asset_id);
                if plan.targets.is_empty() {
                    self.plans.remove(id);
                }
            }
        }
        ids
    }
}
