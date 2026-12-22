//! Adding, checking and changing channels, and the test message.

use std::collections::BTreeSet;
use std::time::Duration;

use labtether_client_core::notifications::{
    ChannelDraft, ChannelKind, ChannelRecord, ChannelTest, DeliveryRecord,
    Notifications as Overview,
};
use labtether_hub_core::alerting::Severity;
use labtether_hub_core::notifications::{Message, Progress, Text};
use labtether_hub_db::pg_notifications::{CHANNEL_SCOPE, SealedSecret};
use labtether_hub_db::unix_now;
use tokio::time::timeout;

use super::send::{self, Destination, Post, SendError};
use super::settings::{Refused, check_settings, has_control, no_doubles, refuse};
use super::{Channel, FAILED, NAME_OF_PHONE_CHANNEL, Notifications, SENT, Secret, row_of_channel};
use crate::http_util::{ApiError, random_id};

const MOST_CHANNELS: usize = 50;
const MOST_TARGETS: usize = 1_000;
const LONGEST_NAME: usize = 80;
const LISTED_MESSAGES: usize = 100;
/// Somebody is waiting for a test, and the app does not wait longer than 35 seconds.
const TEST_WITHIN: Duration = Duration::from_secs(30);

pub(super) const NOT_FOUND: &str = "This channel no longer exists.";
const SECRET_UNREADABLE: &str = "The Hub cannot read the password or token of this channel, because its encryption key is missing or has changed. Enter it again.";
const TEST_MESSAGE: &str = "Test from LabTether";

impl Notifications {
    /// What the Settings page shows.
    pub(super) fn overview(&self) -> Overview {
        let now = unix_now();
        self.read(|data| {
            let channels = data.channels.values().map(|channel| {
                let mut record = channel.record.clone();
                if channel.secret == Secret::Unreadable {
                    let mut problem = record.problem.unwrap_or_default();
                    problem.error = SECRET_UNREADABLE.to_owned();
                    record.problem = Some(problem);
                }
                if let Some(problem) = &mut record.problem {
                    let due = channel.progress.due_unix(now);
                    problem.next_try_unix = due.filter(|_| record.enabled);
                }
                record
            });
            let mut channels: Vec<ChannelRecord> = channels.collect();
            channels.sort_by(|a, b| (a.created_unix, &a.id).cmp(&(b.created_unix, &b.id)));
            Overview {
                channels,
                deliveries: data
                    .history
                    .iter()
                    .rev()
                    .take(LISTED_MESSAGES)
                    .cloned()
                    .collect(),
                phones: data.phones.len(),
                phones_ready: self.parts().relay.is_some(),
            }
        })
    }

    pub(super) async fn add(
        &self,
        draft: ChannelDraft,
        by: String,
    ) -> Result<ChannelRecord, ApiError> {
        let checked = self.check(draft, None).await?;
        self.insert(checked, by).await
    }

    async fn insert(&self, checked: Checked, by: String) -> Result<ChannelRecord, ApiError> {
        if self.read(|data| data.channels.len()) >= MOST_CHANNELS {
            return Err(ApiError::conflict(format!(
                "A Hub has at most {MOST_CHANNELS} channels."
            )));
        }
        let now = unix_now();
        let mut record = checked.record;
        record.id = random_id("nch");
        record.enabled = true;
        record.created_by = by.clone();
        record.created_unix = now;
        record.updated_unix = now;
        let channel = Channel {
            record: record.clone(),
            secret: checked.secret,
            progress: Progress::starting(now),
            unsaved: Vec::new(),
        };
        self.save(&channel, true).await?;
        self.write(|data| data.channels.insert(record.id.clone(), channel));
        self.0.changed.notify_one();
        self.audit(&by, "notification.create", &record).await;
        Ok(record)
    }

    /// The first iPhone that signs up gets alerts without further settings, as in 2.0. A
    /// channel that a person deleted comes back only with another phone.
    pub(super) async fn add_phone_channel(&self, by: String) {
        let exists = self.read(|data| {
            let mut channels = data.channels.values();
            channels.any(|channel| channel.record.kind == ChannelKind::Phone)
        });
        if exists {
            return;
        }
        let checked = Checked {
            record: ChannelRecord {
                name: NAME_OF_PHONE_CHANNEL.to_owned(),
                kind: ChannelKind::Phone,
                ..ChannelRecord::default()
            },
            secret: Secret::None,
        };
        if let Err(err) = self.insert(checked, by).await {
            eprintln!(
                "labtether-hub: channel for iPhones not added: {}",
                err.message()
            );
        }
    }

    pub(super) async fn change(
        &self,
        id: &str,
        draft: ChannelDraft,
        by: &str,
    ) -> Result<ChannelRecord, ApiError> {
        let checked = self.check(draft, Some(id)).await?;
        self.update(id, by, "notification.update", |channel, now| {
            channel.record = ChannelRecord {
                updated_unix: now,
                ..checked.record
            };
            let is_new = channel.secret != checked.secret;
            channel.secret = checked.secret;
            channel.progress.try_now(now);
            is_new
        })
        .await
    }

    pub(super) async fn set_enabled(
        &self,
        id: &str,
        on: bool,
        by: &str,
    ) -> Result<ChannelRecord, ApiError> {
        let action = if on {
            "notification.enable"
        } else {
            "notification.disable"
        };
        let mut unsent = None;
        let record = self
            .update(id, by, action, |channel, now| {
                if channel.record.enabled != on {
                    channel.record.enabled = on;
                    channel.record.updated_unix = now;
                    unsent = channel.progress.stop();
                    channel.progress.resume(now);
                }
                false
            })
            .await?;
        if let Some(message) = unsent {
            let words = self.history_line(&message);
            let error = Some("The channel was turned off.".to_owned());
            let record = history_record(id, &message, words, FAILED, error);
            self.remember(id, record);
            self.save_progress(id).await;
        }
        Ok(record)
    }

    /// Changes a channel in the database and then here. `change` returns whether the secret is
    /// another one.
    async fn update(
        &self,
        id: &str,
        by: &str,
        action: &str,
        change: impl FnOnce(&mut Channel, i64) -> bool,
    ) -> Result<ChannelRecord, ApiError> {
        let saving = self.0.saving.lock().await;
        let now = unix_now();
        let copy = self.read(|data| data.channels.get(id).map(Channel::copy));
        let mut channel = copy.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        let new_secret = change(&mut channel, now);
        self.save(&channel, new_secret).await?;
        let record = channel.record.clone();
        self.write(|data| {
            // The worker may have gone on while this was saved. Its progress counts, except
            // that a channel that was turned on or off starts again.
            if let Some(known) = data.channels.get_mut(id) {
                if known.record.enabled == record.enabled {
                    known.progress.try_now(now);
                } else {
                    known.progress = channel.progress;
                }
                known.record = ChannelRecord {
                    last_sent_unix: known.record.last_sent_unix,
                    problem: known.record.problem.take(),
                    ..channel.record
                };
                known.secret = channel.secret;
            }
        });
        drop(saving);
        self.0.changed.notify_one();
        self.audit(by, action, &record).await;
        Ok(record)
    }

    pub(super) async fn delete(&self, id: &str, by: &str) -> Result<(), ApiError> {
        let saving = self.0.saving.lock().await;
        let record = self.read(|data| Some(data.channels.get(id)?.record.clone()));
        let record = record.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        if let Some(pg) = &self.parts().pg {
            let deleted = pg.notifications.delete_channel(id).await;
            deleted.map_err(|err| not_saved(&err))?;
        }
        self.write(|data| {
            data.channels.remove(id);
            data.history.retain(|delivery| delivery.channel_id != id);
        });
        drop(saving);
        self.audit(by, "notification.delete", &record).await;
        Ok(())
    }

    async fn save(&self, channel: &Channel, new_secret: bool) -> Result<(), ApiError> {
        let Some(pg) = &self.parts().pg else {
            return Ok(());
        };
        let row = row_of_channel(&channel.record, &channel.progress);
        let sealed;
        let secret = match &channel.secret {
            Secret::Known(secret) if new_secret => {
                let key = self.parts().key.get();
                sealed = key
                    .seal(CHANNEL_SCOPE, &row.id, secret)
                    .map_err(ApiError::conflict)?;
                SealedSecret::Set(&sealed)
            }
            Secret::None => SealedSecret::Remove,
            _ => SealedSecret::Keep,
        };
        let saved = pg.notifications.save_channel(&row, secret).await;
        saved.map_err(|err| not_saved(&err))
    }

    async fn audit(&self, by: &str, action: &str, record: &ChannelRecord) {
        let audit = &self.parts().audit;
        audit
            .record_for(by, action, &record.id, "succeeded", &record.name)
            .await;
    }

    /// Sends a test message. With a draft, the settings are those of the form, and nothing is
    /// saved.
    pub(super) async fn test(
        &self,
        id: Option<&str>,
        draft: Option<ChannelDraft>,
        by: &str,
    ) -> Result<ChannelTest, ApiError> {
        let (record, secret) = match draft {
            Some(draft) => {
                let checked = self.check(draft, id).await?;
                (checked.record, checked.secret)
            }
            None => {
                let id = id.ok_or_else(|| refuse("Name the channel to test."))?;
                let saved = self.read(|data| {
                    let channel = data.channels.get(id)?;
                    Some((channel.record.clone(), channel.secret.clone()))
                });
                let known = saved.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
                return self.test_saved(id, known, by).await;
            }
        };
        let sent = self.send_test(&record, secret).await;
        Ok(self.tested(by, &record, sent).await)
    }

    async fn test_saved(
        &self,
        id: &str,
        (record, secret): (ChannelRecord, Secret),
        by: &str,
    ) -> Result<ChannelTest, ApiError> {
        let started = unix_now();
        let sent = self.send_test(&record, secret).await;
        let (status, error) = match &sent {
            Ok(()) => (SENT, None),
            Err(err) => (FAILED, Some(err.error.clone())),
        };
        self.remember(
            id,
            DeliveryRecord {
                id: random_id("ntm"),
                channel_id: id.to_owned(),
                message: TEST_MESSAGE.to_owned(),
                status: status.to_owned(),
                error,
                attempts: 1,
                is_test: true,
                created_unix: started,
                updated_unix: unix_now(),
                next_try_unix: None,
            },
        );
        if sent.is_ok() {
            // It works again, so nothing has to wait any longer.
            self.write(|data| {
                if let Some(channel) = data.channels.get_mut(id) {
                    channel.progress.try_now(unix_now());
                }
            });
            self.0.changed.notify_one();
        }
        self.save_progress(id).await;
        Ok(self.tested(by, &record, sent).await)
    }

    async fn tested(
        &self,
        by: &str,
        record: &ChannelRecord,
        sent: Result<(), SendError>,
    ) -> ChannelTest {
        let error = sent.err().map(|err| err.error);
        let outcome = if error.is_none() {
            "succeeded"
        } else {
            "failed"
        };
        let detail = match &error {
            None => record.name.clone(),
            Some(error) => format!("{}: {error}", record.name),
        };
        let audit = &self.parts().audit;
        audit
            .record_for(by, "notification.test", &record.id, outcome, &detail)
            .await;
        ChannelTest {
            ok: error.is_none(),
            error,
        }
    }

    async fn send_test(&self, record: &ChannelRecord, secret: Secret) -> Result<(), SendError> {
        let post = Post {
            id: random_id("ntm"),
            text: Text {
                title: TEST_MESSAGE.to_owned(),
                lines: Vec::new(),
                severity: Severity::Info,
                is_good_news: false,
            },
            link: self.0.link.get().cloned(),
        };
        let sent = async {
            if record.kind == ChannelKind::Phone {
                return self.send_test_to_phones(&post).await;
            }
            send::send(&destination(record, secret)?, &post).await
        };
        let late = "The server did not say within 30 seconds whether it took the message.";
        let sent = timeout(TEST_WITHIN, sent).await;
        sent.unwrap_or_else(|_| Err(SendError::for_now(late)))
    }

    /// Checks everything a person can get wrong, so that a channel that is saved can work.
    async fn check(&self, draft: ChannelDraft, id: Option<&str>) -> Result<Checked, Refused> {
        let known = match id {
            None => None,
            Some(id) => {
                let known = self.read(|data| {
                    let channel = data.channels.get(id)?;
                    Some((channel.record.clone(), channel.secret.clone()))
                });
                Some(known.ok_or_else(|| ApiError::not_found(NOT_FOUND))?)
            }
        };
        let name = draft.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > LONGEST_NAME {
            return Err(refuse(format!(
                "Enter a name with 1 to {LONGEST_NAME} characters."
            )));
        }
        if has_control(&name) {
            return Err(refuse("Write the name on one line."));
        }
        let (before, old_secret) = known.unwrap_or_default();
        if id.is_some() && before.kind != draft.kind {
            return Err(refuse("Add a new channel for another kind of service."));
        }
        let device_ids = no_doubles(draft.device_ids);
        let group_ids = no_doubles(draft.group_ids);
        self.check_targets(&before, &device_ids, &group_ids).await?;

        let typed = draft.secret.map(|secret| match draft.kind {
            ChannelKind::Email => secret,
            _ => secret.trim().to_owned(),
        });
        let (mut settings, secret) =
            check_settings(draft.kind, draft.settings, typed, |settings| {
                if id.is_none() || old_secret == Secret::None {
                    return Ok(Secret::None);
                }
                // Otherwise a changed address would get the password of the old server.
                let same_server = (&settings.server, settings.port, settings.security)
                    == (
                        &before.settings.server,
                        before.settings.port,
                        before.settings.security,
                    );
                if same_server || draft.kind == ChannelKind::Slack {
                    Ok(old_secret)
                } else {
                    Err(refuse(
                        "Enter the password or token again, because the server is another one.",
                    ))
                }
            })?;
        if draft.kind == ChannelKind::Slack && settings.server.is_empty() {
            settings.server = before.settings.server.clone();
        }
        Ok(Checked {
            record: ChannelRecord {
                name,
                kind: draft.kind,
                settings,
                has_secret: secret != Secret::None,
                level: draft.level,
                device_ids,
                group_ids,
                ..before
            },
            secret,
        })
    }

    async fn check_targets(
        &self,
        before: &ChannelRecord,
        devices: &[String],
        groups: &[String],
    ) -> Result<(), Refused> {
        if devices.len() + groups.len() > MOST_TARGETS {
            return Err(refuse(format!(
                "Choose at most {MOST_TARGETS} devices and groups."
            )));
        }
        let new = devices.iter().filter(|id| !before.device_ids.contains(id));
        let new: BTreeSet<&str> = new.map(String::as_str).collect();
        if !new.is_empty() {
            let known = self.parts().store.list_assets().await;
            let known =
                known.map_err(|_| ApiError::internal("The Hub cannot read its devices."))?;
            let known = known
                .iter()
                .filter(|asset| new.contains(asset.asset_id.as_str()));
            if known.count() < new.len() {
                return Err(refuse("One of these devices no longer exists."));
            }
        }
        let known = self.parts().groups.read();
        let known = known.unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut new = groups.iter().filter(|id| !before.group_ids.contains(id));
        if new.any(|id| known.get_group(id).is_none()) {
            return Err(refuse("One of these groups no longer exists."));
        }
        Ok(())
    }
}

/// A draft that can be saved or sent to.
struct Checked {
    record: ChannelRecord,
    secret: Secret,
}

impl Channel {
    fn copy(&self) -> Self {
        Self {
            record: self.record.clone(),
            secret: self.secret.clone(),
            progress: self.progress.clone(),
            unsaved: Vec::new(),
        }
    }
}

pub(super) fn destination(
    record: &ChannelRecord,
    secret: Secret,
) -> Result<Destination, SendError> {
    Ok(Destination {
        kind: record.kind,
        settings: record.settings.clone(),
        secret: match secret {
            Secret::None => String::new(),
            Secret::Known(secret) => secret,
            Secret::Unreadable => return Err(SendError::refused(SECRET_UNREADABLE)),
        },
    })
}

pub(super) fn history_record(
    channel_id: &str,
    message: &Message,
    words: String,
    status: &str,
    error: Option<String>,
) -> DeliveryRecord {
    DeliveryRecord {
        id: message.id.clone(),
        channel_id: channel_id.to_owned(),
        message: words,
        status: status.to_owned(),
        error,
        attempts: message.attempts,
        is_test: false,
        created_unix: message.created_unix,
        updated_unix: unix_now(),
        next_try_unix: (status == super::WAITING).then_some(message.due_unix),
    }
}

fn not_saved(err: &sqlx::Error) -> ApiError {
    eprintln!("labtether-hub: channel not saved: {err}");
    ApiError::internal("The Hub could not save the channel.")
}
