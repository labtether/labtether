//! The iPhones that signed up for push messages, and sending to them through the push relay.

use std::collections::BTreeSet;
use std::sync::Arc;

use labtether_client_core::notifications::ChannelKind;
use labtether_hub_core::notifications::{
    Failure, Item, Message, Outcome, Phase, PhonePreferences, Text, compose,
};
use labtether_hub_db::pg_notifications::{PHONE_SCOPE, PgPhoneRow};
use labtether_hub_db::unix_now;
use serde_json::{Map, Value, json};
use sqlx::types::Json;
use tokio::task::JoinSet;

use super::send::{Post, SendError, shortened};
use super::{Notifications, when};
use crate::access;
use crate::http_util::ApiError;
use crate::routes_parity::{Push, PushRelayOutcome, PushType};

const MOST_PHONES: usize = 32;
/// Apple takes 4096 bytes. Quotes and line breaks need two in JSON.
const LONGEST_TITLE: usize = 400;
const LONGEST_BODY: usize = 1_200;
const KEPT_FOR_A_PHONE_THAT_IS_OFF: i64 = 24 * 60 * 60;
const NO_PHONE: &str =
    "No iPhone has signed up. Open the LabTether app on your iPhone and allow notifications.";
const NO_RELAY: &str = "Push messages are turned off on this Hub.";

/// A phone that wants push messages.
#[derive(Clone)]
pub(crate) struct SavedPhone {
    pub device_id: String,
    /// The account that signed in on it.
    pub user_id: String,
    pub environment: String,
    pub time_zone: String,
    pub preferences: PhonePreferences,
    /// What the relay knows the phone by. Whoever has it can send to the phone.
    pub relay_id: String,
    pub created_unix: i64,
}

impl SavedPhone {
    pub(super) fn from_row(row: PgPhoneRow, relay_id: String) -> Self {
        Self {
            device_id: row.device_id,
            user_id: row.user_id,
            environment: row.environment,
            time_zone: row.time_zone,
            preferences: serde_json::from_value(row.preferences.0).unwrap_or_default(),
            relay_id,
            created_unix: row.created_unix,
        }
    }

    fn row(&self, now: i64) -> PgPhoneRow {
        PgPhoneRow {
            device_id: self.device_id.clone(),
            user_id: self.user_id.clone(),
            environment: self.environment.clone(),
            time_zone: self.time_zone.clone(),
            preferences: Json(serde_json::to_value(&self.preferences).unwrap_or_default()),
            created_unix: self.created_unix,
            updated_unix: now,
        }
    }

    /// The part of a message that this phone wants to hear, in its own time.
    fn text(&self, message: &Message, now: i64) -> Option<(Vec<Item>, Text)> {
        let zone = when::zone_named(&self.time_zone);
        let minutes = zone
            .as_ref()
            .and_then(|zone| when::minutes_of_day(zone, now));
        let wanted = message.items.iter();
        let wanted = wanted.filter(|item| self.preferences.wants(item, minutes));
        let items: Vec<Item> = wanted.cloned().collect();
        if items.is_empty() {
            return None;
        }
        let zone = zone.unwrap_or_else(when::hub_zone);
        let text = compose(&items, message.left_out, &when::clock_words(&zone, now));
        Some((items, text))
    }
}

/// Reads the preferences that the app sends along. The app also knows the severity "high",
/// which this Hub does not have.
pub(crate) fn preferences(mut sent: Map<String, Value>) -> Result<PhonePreferences, ApiError> {
    sent.retain(|_, value| !value.is_null());
    if let Some(severity) = sent.get_mut("minimum_severity")
        && severity == "high"
    {
        *severity = "critical".into();
    }
    serde_json::from_value(Value::Object(sent))
        .map_err(|_| ApiError::bad_request("The Hub does not know these notification settings."))
}

impl Notifications {
    /// Adds a phone or changes it. `phone.created_unix` is set here.
    pub(crate) async fn sign_up(&self, mut phone: SavedPhone, by: String) -> Result<(), ApiError> {
        let now = unix_now();
        let saving = self.0.saving.lock().await;
        let (known, count, replaced) = self.read(|data| {
            let known = data
                .phones
                .get(&phone.device_id)
                .map(|old| old.created_unix);
            // The app was installed again and got another device ID.
            let same = data
                .phones
                .values()
                .find(|old| old.relay_id == phone.relay_id && old.device_id != phone.device_id);
            (
                known,
                data.phones.len(),
                same.map(|old| old.device_id.clone()),
            )
        });
        if known.is_none() && replaced.is_none() && count >= MOST_PHONES {
            return Err(ApiError::too_many_requests(format!(
                "A Hub sends to at most {MOST_PHONES} iPhones."
            )));
        }
        phone.created_unix = known.unwrap_or(now);
        if let Some(pg) = &self.parts().pg {
            let key = self.parts().key.get();
            let sealed = key.seal(PHONE_SCOPE, &phone.device_id, &phone.relay_id);
            let sealed = sealed.map_err(ApiError::conflict)?;
            let saved = pg.notifications.save_phone(&phone.row(now), &sealed).await;
            saved.map_err(|err| not_saved(&err))?;
            if let Some(old) = &replaced {
                let deleted = pg.notifications.delete_phone(old).await;
                deleted.map_err(|err| not_saved(&err))?;
            }
        }
        let device_id = phone.device_id.clone();
        self.write(|data| {
            if let Some(old) = &replaced {
                data.phones.remove(old);
            }
            data.phones.insert(phone.device_id.clone(), phone);
            // What failed because there was no phone can go out now.
            let channels = data.channels.values_mut();
            for channel in channels.filter(|channel| channel.record.kind == ChannelKind::Phone) {
                channel.progress.try_now(now);
            }
        });
        drop(saving);
        self.0.changed.notify_one();
        if known.is_none() {
            let audit = &self.parts().audit;
            audit
                .record_for(&by, "notification.phone.add", &device_id, "succeeded", "")
                .await;
            self.add_phone_channel(by).await;
        }
        Ok(())
    }

    /// Whose phone it is, if the Hub knows it.
    pub(crate) fn owner_of(&self, device_id: &str) -> Option<String> {
        self.read(|data| Some(data.phones.get(device_id)?.user_id.clone()))
    }

    pub(crate) async fn sign_out(&self, device_id: &str, by: &str) -> Result<(), ApiError> {
        self.forget_phone(device_id, None).await?;
        let audit = &self.parts().audit;
        audit
            .record_for(by, "notification.phone.delete", device_id, "succeeded", "")
            .await;
        Ok(())
    }

    /// Removes every push phone registered by `user_id` (used during account deletion).
    pub(crate) async fn remove_phones_for_user(&self, user_id: &str) -> Result<(), ApiError> {
        let _one_at_a_time = self.0.saving.lock().await;
        if let Some(pg) = &self.parts().pg {
            let deleted = pg.notifications.delete_phones_for_user(user_id).await;
            deleted.map_err(|err| not_saved(&err))?;
        }
        self.write(|data| {
            data.phones.retain(|_, phone| phone.user_id != user_id);
        });
        Ok(())
    }

    /// With `relay_id`, only while the phone still has it. It may have signed up again.
    async fn forget_phone(&self, device_id: &str, relay_id: Option<&str>) -> Result<(), ApiError> {
        let _one_at_a_time = self.0.saving.lock().await;
        let is_same = self.read(|data| {
            let phone = data.phones.get(device_id);
            phone.is_some_and(|phone| relay_id.is_none_or(|id| id == phone.relay_id))
        });
        if !is_same {
            return Ok(());
        }
        if let Some(pg) = &self.parts().pg {
            let deleted = pg.notifications.delete_phone(device_id).await;
            deleted.map_err(|err| not_saved(&err))?;
        }
        self.write(|data| data.phones.remove(device_id));
        Ok(())
    }

    /// The phones of people who may still sign in.
    fn phones(&self) -> Vec<SavedPhone> {
        let phones: Vec<SavedPhone> = self.read(|data| data.phones.values().cloned().collect());
        if phones.is_empty() {
            return phones;
        }
        let users = self.parts().accounts.service().list_users();
        let active: BTreeSet<String> = users
            .unwrap_or_default()
            .into_iter()
            .filter(|user| !user.disabled)
            .map(|user| user.id)
            .collect();
        let may = |phone: &SavedPhone| {
            phone.user_id == access::HUB_TOKEN_NAME || active.contains(&phone.user_id)
        };
        phones.into_iter().filter(may).collect()
    }

    /// Sends a message to every phone that wants it and does not have it yet.
    pub(super) async fn send_to_phones(&self, message: &Message, now: i64) -> Outcome {
        let phones = self.phones();
        let missing = phones
            .iter()
            .filter(|phone| !message.reached.contains(&phone.device_id));
        let wanted: Vec<(SavedPhone, Value)> = missing
            .filter_map(|phone| {
                let (items, text) = phone.text(message, now)?;
                let count = items.len() + message.left_out;
                Some((phone.clone(), payload(&items, count, &text)))
            })
            .collect();
        if phones.is_empty() {
            return failed(SendError::refused(NO_PHONE), Vec::new());
        }
        if wanted.is_empty() && message.reached.is_empty() {
            return Outcome::NotWanted;
        }
        let (mut reached, error) = match self.deliver(&message.id, wanted, now).await {
            Ok(done) => done,
            Err(err) => return failed(err, message.reached.clone()),
        };
        reached.extend(message.reached.iter().cloned());
        match error {
            Some(err) => failed(err, reached),
            None => Outcome::Sent,
        }
    }

    /// The test goes to every phone, whatever its settings.
    pub(super) async fn send_test_to_phones(&self, post: &Post) -> Result<(), SendError> {
        let phones = self.phones();
        if phones.is_empty() {
            return Err(SendError::refused(NO_PHONE));
        }
        let payload = payload(&[], 0, &post.text);
        let wanted = phones.into_iter().map(|phone| (phone, payload.clone()));
        let (_, error) = self.deliver(&post.id, wanted.collect(), unix_now()).await?;
        error.map_or(Ok(()), Err)
    }

    /// Returns the phones that have it and the first error. A phone that the relay does not
    /// know any more is removed, and is an error only when nobody else has the message.
    async fn deliver(
        &self,
        id: &str,
        wanted: Vec<(SavedPhone, Value)>,
        now: i64,
    ) -> Result<(Vec<String>, Option<SendError>), SendError> {
        let relay = self.parts().relay.clone();
        let relay = relay.ok_or_else(|| SendError::refused(NO_RELAY))?;
        let mut pushes = JoinSet::new();
        for (phone, payload) in wanted {
            let (relay, id) = (Arc::clone(&relay), id.to_owned());
            pushes.spawn(async move {
                let push = Push {
                    registration_id: &phone.relay_id,
                    push_type: PushType::Alert,
                    collapse_id: Some(&id),
                    expires_unix: Some(now + KEPT_FOR_A_PHONE_THAT_IS_OFF),
                    payload: &payload,
                };
                let outcome = relay.send_push(&push).await;
                (phone, outcome)
            });
        }
        let (mut reached, mut error, mut gone) = (Vec::new(), None, None);
        for (phone, outcome) in pushes.join_all().await {
            if outcome.delivered {
                reached.push(phone.device_id.clone());
            } else if outcome.unregistered {
                gone = Some(send_error(outcome));
                let forgotten = self.forget_phone(&phone.device_id, Some(&phone.relay_id));
                if forgotten.await.is_ok() {
                    eprintln!("labtether-hub: an iPhone that takes no more messages was removed");
                }
            } else if error.is_none() {
                error = Some(send_error(outcome));
            }
        }
        if reached.is_empty() {
            error = error.or(gone);
        }
        Ok((reached, error))
    }
}

fn send_error(outcome: PushRelayOutcome) -> SendError {
    SendError {
        error: outcome.error.unwrap_or_default(),
        refused: outcome.refused,
    }
}

fn failed(err: SendError, reached: Vec<String>) -> Outcome {
    Outcome::Failed(Failure {
        error: err.error,
        refused: err.refused,
        reached,
    })
}

/// What the app reads: `alert_id` opens the alert after a tap, and `alert.digest` the list.
fn payload(items: &[Item], count: usize, text: &Text) -> Value {
    // iOS shows a push without a text only as a sound, so a single sentence is the text.
    let alert = if text.lines.is_empty() {
        json!({ "body": shortened(&text.title, LONGEST_BODY) })
    } else {
        json!({
            "title": shortened(&text.title, LONGEST_TITLE),
            "body": shortened(&text.body(), LONGEST_BODY),
        })
    };
    let mut payload = json!({
        "aps": { "alert": alert, "sound": "default" },
        "severity": text.severity.as_str(),
    });
    match items {
        [] => {}
        [item] if count == 1 => {
            let is_over = item.phase == Phase::Ended;
            payload["event"] = if is_over {
                "alert.resolved"
            } else {
                "alert.opened"
            }
            .into();
            payload["alert_id"] = item.asset_id.as_str().into();
        }
        _ => {
            payload["event"] = "alert.digest".into();
            payload["digest_count"] = count.into();
        }
    }
    payload
}

fn not_saved(err: &sqlx::Error) -> ApiError {
    eprintln!("labtether-hub: iPhone not saved: {err}");
    ApiError::internal("The Hub could not save this iPhone.")
}
