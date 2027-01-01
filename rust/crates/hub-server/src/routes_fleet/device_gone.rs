//! What a removed device leaves behind in groups, services, schedules, actions and plans.

use std::sync::PoisonError;

use labtether_hub_db::unix_now;
use tokio::sync::MutexGuard;

use super::target_changes::TargetChanges;
use super::{FleetApiState, pg_sync};

impl FleetApiState {
    /// Held while a device is removed, so that nothing is saved for it in between.
    pub(crate) async fn hold_changes(&self) -> MutexGuard<'_, ()> {
        self.group_changes.lock().await
    }

    /// The targets without `device`. `gone` stands for it where nothing else would be left.
    pub(crate) fn targets_without(&self, device: &str, gone: &str) -> TargetChanges {
        self.read(|data| TargetChanges::without(data, device, gone))
    }

    /// Drops the device from memory. The caller has changed the database.
    pub(crate) async fn forget_device(&self, device: &str, targets: TargetChanges) {
        let changed = targets.schedule_ids();
        let groups: Vec<String> = self.write(|data| {
            targets.apply(data);
            data.services.retain(|service| service.asset_id != device);
            let groups = data.groups.values_mut();
            let groups = groups.filter(|group| group.asset_ids.iter().any(|id| id == device));
            groups
                .map(|group| {
                    group.asset_ids.retain(|id| id != device);
                    group.id.clone()
                })
                .collect()
        });
        if let Some(live) = &self.live_groups {
            let live = live.write().unwrap_or_else(PoisonError::into_inner);
            for group in groups {
                let _ = live.remove_member(&group, device);
            }
        }
        if let Some(live) = &self.live_schedules {
            let tasks: Vec<_> = self.read(|data| {
                let schedules = data.schedules.iter();
                let schedules = schedules.filter(|schedule| changed.contains(&schedule.id));
                schedules.map(pg_sync::live_schedule).collect()
            });
            let mut live = live.write().await;
            for task in tasks {
                if let Err(err) = live.import(task, unix_now()) {
                    eprintln!("labtether-hub: schedule not changed: {err}");
                }
            }
        }
        self.edges.forget_device(device);
    }
}
