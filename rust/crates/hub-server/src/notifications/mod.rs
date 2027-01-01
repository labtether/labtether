//! Tells people about alerts by mail, ntfy, Gotify, Slack and push on the iPhone.
//!
//! - `channels` adds, checks and changes channels, and `routes` is the API for that.
//! - `worker` compares the alerts with what was said and sends what is due. The rules for that
//!   are in `labtether_hub_core::notifications`.
//! - `send` talks to the servers, and `phones` to the iPhones through the push relay.
//!
//! What must survive a restart is saved before and after every try. Without a database it is
//! kept in memory only, like the rest of the Hub.

mod channels;
mod device_gone;
mod phones;
mod routes;
mod send;
mod settings;
#[cfg(test)]
mod tests;
mod when;
mod worker;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use labtether_client_core::notifications::{ChannelProblem, ChannelRecord, DeliveryRecord};
use labtether_hub_core::device_alerts::AlertSuppression;
use labtether_hub_core::groups::GroupManager;
use labtether_hub_core::notifications::Progress;
use labtether_hub_db::HubStore;
use labtether_hub_db::pg_notifications::{
    CHANNEL_SCOPE, PHONE_SCOPE, PgChannelRow, PgNotificationRow,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::types::Json;
use tokio::sync::{Mutex as AsyncMutex, Notify};

use crate::accounts::Accounts;
use crate::audit_log::AuditLog;
use crate::data_key::KeySlot;
use crate::pg_backing::PgHubRepos;
use crate::restore_hold::RestoreHold;
use crate::routes_parity::PushRelayForwarder;
use crate::routes_v2_compat::V2CompatState;

pub(crate) use phones::{SavedPhone, preferences};
pub(crate) use routes::{router, whole};

/// How many messages of the history stay in memory.
const HISTORY: usize = 1_000;
const NAME_OF_PHONE_CHANNEL: &str = "LabTether iOS app";

/// Everything the notifications need from the rest of the Hub.
#[derive(Clone)]
pub(crate) struct Parts {
    pub pg: Option<Arc<PgHubRepos>>,
    pub key: KeySlot,
    pub audit: AuditLog,
    pub store: Arc<dyn HubStore>,
    pub suppression: AlertSuppression,
    pub groups: Arc<RwLock<GroupManager>>,
    pub accounts: Accounts,
    pub hold: RestoreHold,
    pub relay: Option<Arc<PushRelayForwarder>>,
    pub health_checks: V2CompatState,
}

/// The secret of a channel.
#[derive(Clone, Default, PartialEq, Eq)]
enum Secret {
    #[default]
    None,
    Known(String),
    /// It is saved, but the Hub's key does not open it.
    Unreadable,
}

impl Secret {
    fn of(text: String) -> Self {
        if text.is_empty() {
            Self::None
        } else {
            Self::Known(text)
        }
    }
}

struct Channel {
    record: ChannelRecord,
    secret: Secret,
    progress: Progress,
    /// Messages in the history that changed and are not saved yet.
    unsaved: Vec<DeliveryRecord>,
}

#[derive(Default)]
struct Data {
    channels: BTreeMap<String, Channel>,
    phones: BTreeMap<String, SavedPhone>,
    /// Oldest first.
    history: VecDeque<DeliveryRecord>,
}

struct Inner {
    parts: Parts,
    data: RwLock<Data>,
    /// The address of the Hub that people enter.
    link: OnceLock<String>,
    /// One save after the other, so that an older state never replaces a newer one.
    saving: AsyncMutex<()>,
    /// Something changed that may be due now.
    changed: Notify,
}

#[derive(Clone)]
pub struct Notifications(Arc<Inner>);

impl Notifications {
    pub(crate) fn new(parts: Parts) -> Self {
        Self(Arc::new(Inner {
            parts,
            data: RwLock::default(),
            link: OnceLock::new(),
            saving: AsyncMutex::default(),
            changed: Notify::new(),
        }))
    }

    /// Sets the address that messages link to. Only the first call counts.
    pub fn set_link(&self, address: &str) {
        let address = address.trim();
        if address.starts_with("https://") || address.starts_with("http://") {
            let _ = self.0.link.set(address.to_owned());
        }
    }

    fn parts(&self) -> &Parts {
        &self.0.parts
    }

    fn read<T>(&self, look: impl FnOnce(&Data) -> T) -> T {
        look(&self.0.data.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn write<T>(&self, change: impl FnOnce(&mut Data) -> T) -> T {
        change(&mut self.0.data.write().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.parts().pg else {
            return Ok(());
        };
        let failed = |err: sqlx::Error| format!("load notifications: {err}");
        let repo = &pg.notifications;
        let key = self.parts().key.get();
        let now = labtether_hub_db::unix_now();
        let sealed = repo.sealed_secrets(CHANNEL_SCOPE).await.map_err(failed)?;
        let mut secrets: BTreeMap<String, Secret> = sealed
            .into_iter()
            .map(|(id, sealed)| {
                let secret = key.open(CHANNEL_SCOPE, &id, &sealed);
                (id, secret.map_or(Secret::Unreadable, Secret::Known))
            })
            .collect();
        let rows = repo.list_channels().await.map_err(failed)?;
        let history = i64::try_from(HISTORY).unwrap_or(i64::MAX);
        let deliveries = repo.list_deliveries(history).await.map_err(failed)?;
        let sealed = repo.sealed_secrets(PHONE_SCOPE).await.map_err(failed)?;
        let sealed: BTreeMap<String, Vec<u8>> = sealed.into_iter().collect();
        let phones = repo.list_phones().await.map_err(failed)?;
        let phones = phones.into_iter().filter_map(|row| {
            let relay_id = key.open(PHONE_SCOPE, &row.device_id, sealed.get(&row.device_id)?)?;
            Some((row.device_id.clone(), SavedPhone::from_row(row, relay_id)))
        });
        let phones: BTreeMap<String, SavedPhone> = phones.collect();
        self.write(|data| {
            data.phones = phones;
            data.history = deliveries.into_iter().rev().map(record_of_row).collect();
            for row in rows {
                let secret = secrets.remove(&row.id).unwrap_or_default();
                let id = row.id.clone();
                let mut channel = channel_of_row(row, secret);
                channel.progress = channel.progress.after_restart(now);
                for delivery in data.history.iter().filter(|record| record.channel_id == id) {
                    note_result(&mut channel.record, delivery);
                }
                data.channels.insert(id, channel);
            }
        });
        Ok(())
    }

    /// Puts a message into the history, or changes the one that is there.
    fn remember(&self, id: &str, delivery: DeliveryRecord) {
        self.write(|data| {
            let Some(channel) = data.channels.get_mut(id) else {
                return;
            };
            note_result(&mut channel.record, &delivery);
            channel.unsaved.push(delivery.clone());
            let mut known = data.history.iter_mut();
            if let Some(known) = known.find(|known| known.id == delivery.id) {
                *known = delivery;
                return;
            }
            data.history.push_back(delivery);
            if data.history.len() > HISTORY {
                data.history.pop_front();
            }
        });
    }

    /// Saves what changed about the messages of a channel.
    async fn save_progress(&self, id: &str) {
        let _one_at_a_time = self.0.saving.lock().await;
        if self.parts().hold.refusal().is_some() {
            return;
        }
        let taken = self.write(|data| {
            let channel = data.channels.get_mut(id)?;
            let changed = channel.progress.take_changed();
            let emptied = channel.progress.take_emptied();
            let unsaved = std::mem::take(&mut channel.unsaved);
            let nothing = !changed && emptied.is_empty() && unsaved.is_empty();
            let progress = serde_json::to_value(&channel.progress).unwrap_or_default();
            data.history.retain(|known| !emptied.contains(&known.id));
            (!nothing).then_some((progress, unsaved, emptied))
        });
        let (Some((progress, unsaved, emptied)), Some(pg)) = (taken, &self.parts().pg) else {
            return;
        };
        let rows: Vec<PgNotificationRow> = unsaved.iter().map(row_of_record).collect();
        let repo = &pg.notifications;
        if let Err(err) = repo.save_progress(id, &progress, &rows, &emptied).await {
            eprintln!("labtether-hub: notifications not saved: {err}");
            // The next save takes them along.
            self.write(|data| {
                if let Some(channel) = data.channels.get_mut(id) {
                    channel.unsaved.splice(0..0, unsaved);
                    channel.progress.mark_changed();
                }
            });
        }
    }
}

/// Keeps the last success and the failure since then with the channel.
fn note_result(channel: &mut ChannelRecord, delivery: &DeliveryRecord) {
    let at = delivery.updated_unix;
    match &delivery.error {
        None if delivery.status == SENT => {
            channel.last_sent_unix = channel.last_sent_unix.max(Some(at));
            channel.problem = None;
        }
        Some(error) => {
            let since = channel.problem.as_ref().map(|problem| problem.since_unix);
            channel.problem = Some(ChannelProblem {
                error: error.clone(),
                since_unix: since.unwrap_or(at),
                next_try_unix: delivery.next_try_unix,
            });
        }
        None => {}
    }
}

const WAITING: &str = "waiting";
const SENT: &str = "sent";
const FAILED: &str = "failed";

/// The word that an enum has in JSON, and back.
fn word_of(value: &impl serde::Serialize) -> String {
    let value = serde_json::to_value(value).unwrap_or_default();
    value.as_str().unwrap_or_default().to_owned()
}

fn from_word<T: DeserializeOwned + Default>(word: &str) -> T {
    serde_json::from_value(Value::from(word)).unwrap_or_default()
}

fn channel_of_row(row: PgChannelRow, secret: Secret) -> Channel {
    Channel {
        record: ChannelRecord {
            id: row.id,
            name: row.name,
            kind: from_word(&row.kind),
            settings: serde_json::from_value(row.settings.0).unwrap_or_default(),
            has_secret: secret != Secret::None,
            enabled: row.enabled,
            level: from_word(&row.level),
            device_ids: row.device_ids.0,
            group_ids: row.group_ids.0,
            last_sent_unix: None,
            problem: None,
            created_by: row.created_by,
            created_unix: row.created_unix,
            updated_unix: row.updated_unix,
        },
        secret,
        progress: serde_json::from_value(row.progress.0).unwrap_or_default(),
        unsaved: Vec::new(),
    }
}

fn row_of_channel(record: &ChannelRecord, progress: &Progress) -> PgChannelRow {
    PgChannelRow {
        id: record.id.clone(),
        name: record.name.clone(),
        kind: record.kind.slug().to_owned(),
        settings: Json(serde_json::to_value(&record.settings).unwrap_or_default()),
        enabled: record.enabled,
        level: word_of(&record.level),
        device_ids: Json(record.device_ids.clone()),
        group_ids: Json(record.group_ids.clone()),
        progress: Json(serde_json::to_value(progress).unwrap_or_default()),
        created_by: record.created_by.clone(),
        created_unix: record.created_unix,
        updated_unix: record.updated_unix,
    }
}

fn record_of_row(row: PgNotificationRow) -> DeliveryRecord {
    DeliveryRecord {
        id: row.id,
        channel_id: row.channel_id,
        message: row.message,
        status: row.status,
        error: Some(row.error).filter(|error| !error.is_empty()),
        attempts: u32::try_from(row.attempts).unwrap_or_default(),
        is_test: row.is_test,
        created_unix: row.created_unix,
        updated_unix: row.updated_unix,
        next_try_unix: row.next_try_unix,
    }
}

fn row_of_record(record: &DeliveryRecord) -> PgNotificationRow {
    PgNotificationRow {
        id: record.id.clone(),
        channel_id: record.channel_id.clone(),
        message: record.message.replace('\0', " "),
        status: record.status.clone(),
        error: record.error.clone().unwrap_or_default().replace('\0', " "),
        attempts: i64::from(record.attempts),
        is_test: record.is_test,
        created_unix: record.created_unix,
        updated_unix: record.updated_unix,
        next_try_unix: record.next_try_unix,
    }
}
