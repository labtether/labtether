//! Deletes recordings that are too old or need too much room.

use std::time::Duration;

use labtether_hub_db::pg_recordings::PgRecording;
use labtether_hub_db::{StoreError, unix_now};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{MissedTickBehavior, interval};

use super::Recordings;
use crate::audit_log::HUB_ITSELF;

const EVERY: Duration = Duration::from_secs(60);
const DAY: i64 = 24 * 60 * 60;
const MB: i64 = 1024 * 1024;

impl Recordings {
    /// Makes room for `more` bytes. `false` when only recordings that go on are left.
    pub(super) async fn make_room(&self, more: usize) -> Result<bool, StoreError> {
        let Some(pg) = &self.inner.pg else {
            return Ok(false);
        };
        let most = self.settings().max_size_mb.saturating_mul(MB);
        while pg.total_bytes().await?.saturating_add(more as i64) > most {
            let Some(oldest) = pg.oldest(i64::MAX).await? else {
                return Ok(false);
            };
            self.expire(&oldest, "to make room").await?;
        }
        Ok(true)
    }

    /// Applies the limits that an admin set.
    pub async fn tidy(&self, now: i64) -> Result<(), StoreError> {
        let Some(pg) = &self.inner.pg else {
            return Ok(());
        };
        let days = self.settings().keep_days;
        while let Some(old) = pg.oldest(now - days * DAY).await? {
            let why = format!("after {days} days");
            self.expire(&old, &why).await?;
        }
        self.make_room(0).await?;
        Ok(())
    }

    async fn expire(&self, old: &PgRecording, why: &str) -> Result<(), StoreError> {
        let Some(pg) = &self.inner.pg else {
            return Ok(());
        };
        // Another session may have made room with the same one.
        if pg.delete(&old.id).await? {
            let audit = &self.inner.audit;
            audit
                .record_for(
                    HUB_ITSELF,
                    "recording.expire",
                    &old.asset_id,
                    "succeeded",
                    why,
                )
                .await;
        }
        Ok(())
    }

    pub(crate) fn spawn(self, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut ticks = interval(EVERY);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = shutdown.changed() => return,
                    _ = ticks.tick() => {}
                }
                if let Err(err) = self.tidy(unix_now()).await {
                    eprintln!("labtether-hub: old recordings were not deleted: {err}");
                }
            }
        })
    }
}
