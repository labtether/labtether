//! Looks at the alerts, and sends what is due.
//!
//! The alerts in the database are what counts. An event only makes the worker look sooner, so
//! an event that is lost, or a restart of the Hub, loses no message.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use labtether_client_core::notifications::{AlertLevel, ChannelKind, ChannelRecord};
use labtether_hub_core::alerting::Severity;
use labtether_hub_core::device_alerts::AlertKind;
use labtether_hub_core::notifications::{Alert, Failure, Finished, Message, Outcome, compose};
use labtether_hub_db::{StoreError, StoredAlert, unix_now};
use labtether_protocol::canonical_enrollment_asset_id;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};

use super::channels::{destination, history_record};
use super::send::{self, Post};
use super::{FAILED, Notifications, SENT, Secret, WAITING, when};
use crate::http_util::random_id;
use crate::ws_broker::HubEvent;

/// After a start of the Hub every device counts as offline until its agent connects again.
const SETTLE: Duration = Duration::from_secs(60);
const LOOK_EVERY: Duration = Duration::from_secs(15);
/// Alerts that start together are stored one after the other.
const LOOK_AFTER_EVENT: Duration = Duration::from_secs(1);
/// Docker stops the Hub after ten seconds.
const FINISH_WITHIN: Duration = Duration::from_secs(8);

impl Notifications {
    /// Sends messages until `shutdown` signals `true` or closes.
    pub(crate) fn spawn(
        &self,
        mut events: Receiver<HubEvent>,
        mut shutdown: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let notifications = self.clone();
        tokio::spawn(async move {
            let settled = Instant::now() + SETTLE;
            let mut look_at = settled;
            let mut sends = JoinSet::new();
            loop {
                if Instant::now() >= look_at {
                    notifications.look(unix_now()).await;
                    look_at = Instant::now() + LOOK_EVERY;
                }
                notifications.send_due(unix_now(), &mut sends).await;
                let wake = notifications.next_due(unix_now());
                let wake = wake.map_or(look_at, |wait| look_at.min(Instant::now() + wait));
                tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    event = events.recv() => match event {
                        Ok(HubEvent::AlertChanged { .. }) | Err(RecvError::Lagged(_)) => {
                            let soon = Instant::now() + LOOK_AFTER_EVENT;
                            look_at = look_at.min(soon).max(settled);
                        }
                        Ok(_) => {}
                        Err(RecvError::Closed) => break,
                    },
                    () = notifications.0.changed.notified() => {}
                    Some(_) = sends.join_next(), if !sends.is_empty() => {}
                    () = sleep_until(wake) => {}
                }
            }
            let finished = timeout(FINISH_WITHIN, async {
                while sends.join_next().await.is_some() {}
            });
            if finished.await.is_err() {
                eprintln!("labtether-hub: a message was still being sent. It is sent again.");
            }
        })
    }

    /// Compares the alerts with what each channel was told, and saves what is new.
    pub(super) async fn look(&self, now: i64) {
        if self.parts().hold.refusal().is_some() {
            return;
        }
        let records: Vec<ChannelRecord> = self.read(|data| {
            let channels = data.channels.values();
            channels.map(|channel| channel.record.clone()).collect()
        });
        if records.iter().any(|record| record.enabled) {
            let alerts = match self.alerts(now).await {
                Ok(alerts) => alerts,
                Err(err) => {
                    eprintln!("labtether-hub: alerts not read, so no messages: {err}");
                    return;
                }
            };
            for record in records.iter().filter(|record| record.enabled) {
                let alerts = self.alerts_for(record, &alerts);
                self.write(|data| {
                    let channel = data.channels.get_mut(&record.id);
                    if let Some(channel) = channel.filter(|channel| channel.record.enabled) {
                        channel.progress.sweep(&alerts, now, &message_id);
                    }
                });
            }
        }
        for record in &records {
            self.save_progress(&record.id).await;
        }
    }

    async fn alerts(&self, now: i64) -> Result<Vec<Alert>, StoreError> {
        let store = &self.parts().store;
        let last_seen: BTreeMap<String, i64> = store
            .list_assets()
            .await?
            .into_iter()
            .map(|asset| (asset.asset_id, asset.last_seen_unix))
            .collect();
        let alerts = store.list_alerts().await?.into_iter().map(|alert| {
            let started_unix = alert.started_unix.unwrap_or(alert.updated_unix);
            let since_unix = match AlertKind::of_summary(&alert.summary) {
                AlertKind::Offline => {
                    let seen = last_seen.get(&alert.asset_id).copied();
                    seen.filter(|seen| *seen > 0)
                }
                AlertKind::Status => Some(started_unix),
            };
            let ended = alert.resolved_unix.unwrap_or(alert.updated_unix);
            let suppression = &self.parts().suppression;
            Alert {
                severity: severity(&alert),
                started_unix,
                since_unix,
                ended_unix: (!alert.active).then_some(ended),
                acknowledged: alert.acknowledged,
                suppressed: suppression.is_suppressed(&alert.asset_id, now),
                name: if alert.asset_name.trim().is_empty() {
                    alert.asset_id.clone()
                } else {
                    alert.asset_name
                },
                asset_id: alert.asset_id,
                summary: alert.summary,
            }
        });
        Ok(alerts.collect())
    }

    /// The alerts that this channel is for. One that became less serious than the channel wants
    /// is over for it.
    fn alerts_for(&self, record: &ChannelRecord, alerts: &[Alert]) -> Vec<Alert> {
        let everywhere = record.device_ids.is_empty() && record.group_ids.is_empty();
        let mut devices: BTreeSet<String> = record
            .device_ids
            .iter()
            .map(|id| canonical_enrollment_asset_id(id))
            .collect();
        if !record.group_ids.is_empty() {
            let groups = self.parts().groups.read();
            let groups = groups.unwrap_or_else(std::sync::PoisonError::into_inner);
            for id in &record.group_ids {
                // A deleted group has no devices.
                devices.extend(groups.list_members(id).unwrap_or_default());
            }
        }
        let lowest = match record.level {
            AlertLevel::All => Severity::Info,
            AlertLevel::Warning => Severity::Warning,
            AlertLevel::Critical => Severity::Critical,
        };
        let covered = alerts.iter().filter(|alert| {
            everywhere || devices.contains(&canonical_enrollment_asset_id(&alert.asset_id))
        });
        let covered = covered.map(|alert| Alert {
            ended_unix: alert
                .ended_unix
                .or((alert.severity < lowest).then_some(alert.started_unix)),
            ..alert.clone()
        });
        covered.collect()
    }

    /// Starts to send every message that is due.
    pub(super) async fn send_due(&self, now: i64, sends: &mut JoinSet<()>) {
        if self.parts().hold.refusal().is_some() {
            return;
        }
        let due = self.write(|data| {
            let channels = data.channels.iter_mut();
            let channels = channels.filter(|(_, channel)| channel.record.enabled);
            let due = channels.filter_map(|(_, channel)| {
                let message = channel.progress.begin(now)?;
                Some((channel.record.clone(), channel.secret.clone(), message))
            });
            due.collect::<Vec<_>>()
        });
        for (record, secret, message) in due {
            // After a crash this says that the message may have been sent.
            self.save_progress(&record.id).await;
            let notifications = self.clone();
            sends.spawn(async move { notifications.send_one(record, secret, message).await });
        }
    }

    async fn send_one(&self, record: ChannelRecord, secret: Secret, message: Message) {
        let id = record.id.clone();
        let outcome = self.attempt(&record, secret, &message).await;
        let finished = self.write(|data| {
            let channel = data.channels.get_mut(&id)?;
            channel.progress.finish(outcome, unix_now(), &message_id)
        });
        let entry = match finished {
            Some(Finished::Sent(message)) => Some((message, SENT)),
            Some(Finished::Waiting(message)) => Some((message, WAITING)),
            Some(Finished::GaveUp(message)) => Some((message, FAILED)),
            Some(Finished::NotWanted(_)) | None => None,
        };
        if let Some((message, status)) = entry {
            let error = Some(message.error.clone()).filter(|error| !error.is_empty());
            let words = self.history_line(&message);
            let entry = history_record(&id, &message, words, status, error);
            self.remember(&id, entry);
        }
        self.save_progress(&id).await;
    }

    async fn attempt(&self, record: &ChannelRecord, secret: Secret, message: &Message) -> Outcome {
        let now = unix_now();
        if record.kind == ChannelKind::Phone {
            return self.send_to_phones(message, now).await;
        }
        let time = when::clock_words(&when::hub_zone(), now);
        let post = Post {
            id: format!("{}.{}", message.id, message.revision),
            text: compose(&message.items, message.left_out, &time),
            link: self.0.link.get().cloned(),
        };
        let sent = match destination(record, secret) {
            Ok(to) => send::send(&to, &post).await,
            Err(err) => Err(err),
        };
        match sent {
            Ok(()) => Outcome::Sent,
            Err(err) => Outcome::Failed(Failure {
                error: err.error,
                refused: err.refused,
                reached: Vec::new(),
            }),
        }
    }

    /// How a message is called in the history.
    pub(super) fn history_line(&self, message: &Message) -> String {
        let time = when::clock_words(&when::hub_zone(), unix_now());
        compose(&message.items, message.left_out, &time).title
    }

    /// How long until the next message is due.
    fn next_due(&self, now: i64) -> Option<Duration> {
        if self.parts().hold.refusal().is_some() {
            return None;
        }
        let due = self.read(|data| {
            let channels = data.channels.values();
            let channels = channels.filter(|channel| channel.record.enabled);
            channels
                .filter_map(|channel| channel.progress.due_unix(now))
                .min()
        })?;
        Some(Duration::from_secs(
            u64::try_from(due - now).unwrap_or(0).max(1),
        ))
    }
}

/// How serious the alert of a device is.
fn severity(alert: &StoredAlert) -> Severity {
    match AlertKind::of_summary(&alert.summary) {
        AlertKind::Offline => Severity::Critical,
        AlertKind::Status => Severity::Warning,
    }
}

fn message_id() -> String {
    random_id("nmt")
}
