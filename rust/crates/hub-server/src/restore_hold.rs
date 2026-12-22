//! Stops the Hub after a restored backup until it is started again.
//!
//! The Hub keeps accounts, keys, schedules and more in memory. After a restore those no
//! longer match the database, and saving them would overwrite what was restored.

use std::sync::Arc;

use tokio::sync::watch;

use crate::http_util::ApiError;

const RESTORING: &str = "A backup is being restored. Try again in a moment.";
const RESTART: &str = "A backup was restored. Restart the Hub to use it.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Open,
    Restoring,
    Restored,
}

/// Shared by the check in front of the routes, the restore and the workers.
#[derive(Debug, Clone)]
pub struct RestoreHold(Arc<watch::Sender<Stage>>);

impl Default for RestoreHold {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(Stage::Open)))
    }
}

/// A restore that is going on. Dropping it without [`Self::done`] opens the Hub again.
pub(crate) struct Restoring {
    hold: RestoreHold,
    done: bool,
}

impl RestoreHold {
    /// Refuses everything from now on. `Err` when another restore came first.
    pub(crate) fn begin(&self) -> Result<Restoring, ApiError> {
        let began = self.0.send_if_modified(|stage| {
            let open = *stage == Stage::Open;
            if open {
                *stage = Stage::Restoring;
            }
            open
        });
        if began {
            Ok(Restoring {
                hold: self.clone(),
                done: false,
            })
        } else {
            Err(self
                .refusal()
                .unwrap_or_else(|| ApiError::conflict(RESTORING)))
        }
    }

    /// Why the Hub takes no requests now, if so.
    pub(crate) fn refusal(&self) -> Option<ApiError> {
        match *self.0.borrow() {
            Stage::Open => None,
            Stage::Restoring => Some(ApiError::unavailable(RESTORING).with_no_store()),
            Stage::Restored => Some(
                ApiError::unavailable(RESTART)
                    .with_code("restart_required")
                    .with_no_store(),
            ),
        }
    }

    /// Waits until a backup was restored.
    pub async fn restored(&self) {
        let mut stage = self.0.subscribe();
        // The sender lives as long as `self`, so this ends only with a restore.
        let _ = stage.wait_for(|stage| *stage == Stage::Restored).await;
    }
}

impl Restoring {
    pub(crate) fn done(mut self) {
        self.done = true;
        self.hold.0.send_replace(Stage::Restored);
    }
}

impl Drop for Restoring {
    fn drop(&mut self) {
        if !self.done {
            self.hold.0.send_replace(Stage::Open);
        }
    }
}
