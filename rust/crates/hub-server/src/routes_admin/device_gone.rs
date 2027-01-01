//! Alert rules, silences and log lines of a device that was removed.

use std::sync::PoisonError;

use tokio::sync::MutexGuard;

use super::AdminApiState;

impl AdminApiState {
    /// Held while a device is removed, so that no rule is saved for it in between.
    pub(crate) async fn hold_changes(&self) -> MutexGuard<'_, ()> {
        self.rule_changes.lock().await
    }

    /// Drops what is only for this device from memory. The caller has changed the database.
    pub(crate) fn forget_device(&self, device: &str) {
        let (rules, silences) = {
            let records = self.inner.write();
            let mut records = records.unwrap_or_else(PoisonError::into_inner);
            records.logs.retain(|line| line.asset_id != device);
            let rules = records
                .rules
                .extract_if(.., |rule| rule.asset_id.as_deref() == Some(device));
            let rules: Vec<String> = rules.map(|rule| rule.id).collect();
            let silences = records.silences.extract_if(.., |silence| {
                silence.matchers.get("asset_id").map(String::as_str) == Some(device)
            });
            let silences: Vec<String> = silences.map(|silence| silence.id).collect();
            (rules, silences)
        };
        if let Some(engine) = &self.alerting {
            let mut engine = engine.write().unwrap_or_else(PoisonError::into_inner);
            for id in rules {
                let _ = engine.delete_rule(&id);
            }
            for id in silences {
                let _ = engine.delete_silence(&id);
            }
        }
    }
}
