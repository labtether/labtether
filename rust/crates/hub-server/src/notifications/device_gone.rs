//! Channels that are for a device that was removed.

use tokio::sync::MutexGuard;

use super::Notifications;

impl Notifications {
    /// Held while a device is removed, so that no channel is saved in between.
    pub(crate) async fn hold_changes(&self) -> MutexGuard<'_, ()> {
        self.0.saving.lock().await
    }

    /// The devices of each channel that is for `device`, without it. A channel without devices
    /// and groups is for everything, so `gone` stands for the device where it was the only one.
    pub(crate) fn devices_without(&self, device: &str, gone: &str) -> Vec<(String, Vec<String>)> {
        self.read(|data| {
            let records = data.channels.values().map(|channel| &channel.record);
            let records = records.filter(|record| record.device_ids.iter().any(|id| id == device));
            let changed = records.map(|record| {
                let mut devices = record.device_ids.clone();
                devices.retain(|id| id != device);
                if devices.is_empty() && record.group_ids.is_empty() {
                    devices.push(gone.to_owned());
                }
                (record.id.clone(), devices)
            });
            changed.collect()
        })
    }

    /// Puts what [`Self::devices_without`] returned in place. The caller has saved it.
    pub(crate) fn set_devices(&self, changed: Vec<(String, Vec<String>)>) {
        self.write(|data| {
            for (id, devices) in changed {
                if let Some(channel) = data.channels.get_mut(&id) {
                    channel.record.device_ids = devices;
                }
            }
        });
    }
}
