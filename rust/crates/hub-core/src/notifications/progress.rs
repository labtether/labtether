//! What was said through one channel, and what still has to go out.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::{Alert, Item, Phase, Topic};
use crate::alerting::Severity;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
/// A message waits this long for more alerts of the same burst.
const BURST_PAUSE: i64 = 20;
/// It does not wait longer than this, however many alerts come. What starts and ends within
/// this time is not worth a message.
const BURST_LONGEST: i64 = MINUTE;
/// How often a device may start an alert within an hour before the channel says so once and
/// then stays quiet about it.
const STARTS_AN_HOUR: usize = 3;
/// How long the device must stay the same before it is talked about again.
const CALM_AFTER: i64 = 15 * MINUTE;
/// The most messages a channel sends in ten minutes. What comes on top waits and is joined.
pub const MOST_IN_TEN_MINUTES: usize = 10;
const LIMIT_WINDOW: i64 = 10 * MINUTE;
/// After this time an alert is old news.
const GIVE_UP_AFTER: i64 = 24 * HOUR;
const MOST_ITEMS: usize = 500;
/// Pauses after the first, second and further tries when there was no answer.
const PAUSES: [i64; 7] = [
    30,
    MINUTE,
    2 * MINUTE,
    5 * MINUTE,
    15 * MINUTE,
    30 * MINUTE,
    HOUR,
];
/// A wrong password does not get better by itself, and many tries can lock an account.
const PAUSES_REFUSED: [i64; 3] = [15 * MINUTE, 30 * MINUTE, HOUR];

/// The last thing known about the alert of one device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Told {
    started_unix: i64,
    topic: Topic,
    /// What was said, so that its end is said about the same thing.
    summary: String,
    severity: Severity,
    /// The alert lasts, and the person was or will be told about it.
    open: bool,
    /// When alerts started in the last hour.
    starts: Vec<i64>,
    /// It came and went too often, so the channel stays quiet about it.
    restless: bool,
    changed_unix: i64,
}

/// One message, sent or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    /// Grows with every change of the content, so that a mail program does not take the new
    /// text for the old one.
    pub revision: u32,
    pub items: Vec<Item>,
    /// How many more there were than a message holds.
    pub left_out: usize,
    pub created_unix: i64,
    pub due_unix: i64,
    pub attempts: u32,
    pub refused: bool,
    pub error: String,
    /// Phones that already have it.
    pub reached: Vec<String>,
}

impl Message {
    fn new(id: String, now: i64) -> Self {
        Self {
            id,
            revision: 0,
            items: Vec::new(),
            left_out: 0,
            created_unix: now,
            due_unix: now + BURST_PAUSE,
            attempts: 0,
            refused: false,
            error: String::new(),
            reached: Vec::new(),
        }
    }

    /// Adds something to say. While the message is young, a start and an end cancel out.
    fn add(&mut self, item: Item, young: bool) {
        self.revision += 1;
        // Everybody gets the new text.
        self.reached.clear();
        let same = |known: &Item| known.asset_id == item.asset_id;
        let Some(at) = self.items.iter().rposition(same) else {
            return self.push(item);
        };
        let known = &mut self.items[at];
        match (known.phase, item.phase) {
            (Phase::Started, Phase::Ended) if young && !known.follows => {
                self.items.remove(at);
            }
            (Phase::Started, Phase::Ended) if !young && !known.follows => {
                known.phase = Phase::Passed;
                known.until_unix = item.until_unix;
            }
            // The person still believes that it lasts, and so it does.
            (Phase::Ended, Phase::Started) if young && known.topic == item.topic => {
                self.items.remove(at);
            }
            (Phase::Passed, _) | (Phase::Ended, Phase::Started) => self.push(item),
            _ => {
                let follows = known.follows;
                *known = Item { follows, ..item };
            }
        }
    }

    fn push(&mut self, item: Item) {
        if self.items.len() < MOST_ITEMS {
            self.items.push(item);
        } else {
            self.left_out += 1;
        }
    }

    fn pause(&self) -> i64 {
        let pauses: &[i64] = if self.refused {
            &PAUSES_REFUSED
        } else {
            &PAUSES
        };
        let index = usize::try_from(self.attempts).unwrap_or(usize::MAX);
        pauses[index.saturating_sub(1).min(pauses.len() - 1)]
    }
}

/// Why a message did not arrive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Failure {
    /// In words for the person.
    pub error: String,
    /// The server answered and does not want it, so trying again soon does not help.
    pub refused: bool,
    pub reached: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    /// Nobody wanted to hear about it, such as a phone in its quiet hours.
    NotWanted,
    Failed(Failure),
}

/// What became of a message after a try.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finished {
    Sent(Message),
    NotWanted(Message),
    /// It goes out again at `due_unix`.
    Waiting(Message),
    /// It is too old. Its newer part, if any, still waits.
    GaveUp(Message),
}

/// Everything about one channel that must survive a restart of the Hub.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    /// Alerts that opened before the channel was added or turned on are not sent.
    since_unix: i64,
    told: BTreeMap<String, Told>,
    waiting: Option<Message>,
    /// Handed to the server. After a crash nobody knows whether it arrived.
    sending: Option<Message>,
    sent_unix: VecDeque<i64>,
    #[serde(skip)]
    changed: bool,
    /// Messages in the history that have nothing left to say.
    #[serde(skip)]
    emptied: Vec<String>,
}

impl Progress {
    /// A channel that is on from now.
    pub fn starting(now: i64) -> Self {
        Self {
            since_unix: now,
            ..Self::default()
        }
    }

    /// Takes back what was being sent when the Hub stopped. It goes out again with the same
    /// id, because a message twice is better than none.
    pub fn after_restart(mut self, now: i64) -> Self {
        if let Some(mut lost) = self.sending.take() {
            lost.due_unix = now;
            self.put_back(lost, now);
        }
        self
    }

    /// Whether something changed since the last call, so that it must be saved.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// The last save failed, so it must be saved again.
    pub fn mark_changed(&mut self) {
        self.changed = true;
    }

    /// IDs of messages in the history that do not go out any more.
    pub fn take_emptied(&mut self) -> Vec<String> {
        std::mem::take(&mut self.emptied)
    }

    /// Compares the alerts of the devices that this channel is for with what was said.
    /// `new_id` names a new message.
    pub fn sweep<'a>(
        &mut self,
        alerts: impl IntoIterator<Item = &'a Alert>,
        now: i64,
        new_id: &dyn Fn() -> String,
    ) {
        let mut seen = BTreeSet::new();
        for alert in alerts {
            seen.insert(alert.asset_id.as_str());
            match alert.ended_unix {
                None => self.lasting(alert, now, new_id),
                Some(ended) => self.ended(alert, ended, now, new_id),
            }
        }
        let forgotten = |(id, told): (&String, &Told)| {
            let is_old = !told.open && !told.restless && now - told.changed_unix > HOUR;
            (is_old || !seen.contains(id.as_str())).then(|| id.clone())
        };
        let forgotten: Vec<String> = self.told.iter().filter_map(forgotten).collect();
        for id in forgotten {
            self.told.remove(&id);
            self.changed = true;
            if !seen.contains(id.as_str()) {
                self.unsay(&id);
            }
        }
    }

    fn lasting(&mut self, alert: &Alert, now: i64, new_id: &dyn Fn() -> String) {
        let topic = Topic::of_summary(&alert.summary);
        let hold = alert.acknowledged || alert.suppressed;
        let known = self.told.get_mut(&alert.asset_id).filter(|told| {
            told.open
                && told.started_unix == alert.started_unix
                && told.topic == topic
                && told.severity >= alert.severity
        });
        if let Some(told) = known {
            if hold {
                if self.unsay(&alert.asset_id) {
                    self.told.remove(&alert.asset_id);
                }
            } else if told.restless && now - told.changed_unix >= CALM_AFTER {
                told.restless = false;
                told.starts.clear();
                self.say(alert, Phase::Started, false, now, new_id);
            }
            return;
        }
        if hold || alert.started_unix < self.since_unix {
            return;
        }
        self.changed = true;
        let known = self.told.remove(&alert.asset_id);
        let follows = known.as_ref().is_some_and(|told| told.open);
        let mut starts = known
            .as_ref()
            .map_or_else(Vec::new, |told| told.starts.clone());
        starts.retain(|start| now - start < HOUR);
        starts.push(now);
        let was_restless = known.is_some_and(|told| told.restless);
        let restless = was_restless || starts.len() > STARTS_AN_HOUR;
        if was_restless {
            // Only whether there were too many counts.
            starts.truncate(STARTS_AN_HOUR + 1);
        }
        self.told.insert(
            alert.asset_id.clone(),
            Told {
                started_unix: alert.started_unix,
                topic,
                summary: alert.summary.clone(),
                severity: alert.severity,
                open: true,
                starts,
                restless,
                changed_unix: now,
            },
        );
        match (was_restless, restless) {
            (true, _) => {}
            (false, true) => self.say(alert, Phase::Restless, follows, now, new_id),
            (false, false) => self.say(alert, Phase::Started, follows, now, new_id),
        }
    }

    fn ended(&mut self, alert: &Alert, ended: i64, now: i64, new_id: &dyn Fn() -> String) {
        let Some(told) = self.told.get_mut(&alert.asset_id) else {
            return;
        };
        let calm = told.restless && now - told.changed_unix >= CALM_AFTER;
        if !told.open && !calm {
            return;
        }
        self.changed = true;
        if told.open {
            told.open = false;
            told.changed_unix = now;
            if told.restless {
                return;
            }
        } else {
            told.restless = false;
            told.starts.clear();
        }
        if alert.suppressed {
            self.unsay(&alert.asset_id);
        } else {
            let alert = Alert {
                summary: told.summary.clone(),
                severity: told.severity,
                ended_unix: Some(ended),
                ..alert.clone()
            };
            self.say(&alert, Phase::Ended, false, now, new_id);
        }
    }

    /// Takes back a start that did not go out yet. Returns whether there was one.
    fn unsay(&mut self, asset_id: &str) -> bool {
        let Some(message) = &mut self.waiting else {
            return false;
        };
        let before = message.items.len();
        message
            .items
            .retain(|item| item.asset_id != asset_id || item.phase != Phase::Started);
        if message.items.len() == before {
            return false;
        }
        message.revision += 1;
        self.changed = true;
        self.drop_empty();
        true
    }

    fn say(
        &mut self,
        alert: &Alert,
        phase: Phase,
        follows: bool,
        now: i64,
        new_id: &dyn Fn() -> String,
    ) {
        self.changed = true;
        let item = Item {
            asset_id: alert.asset_id.clone(),
            name: alert.name.clone(),
            topic: Topic::of_summary(&alert.summary),
            summary: alert.summary.clone(),
            severity: alert.severity,
            phase,
            since_unix: alert.since_unix,
            until_unix: alert.ended_unix,
            queued_unix: now,
            follows,
        };
        let message = self
            .waiting
            .get_or_insert_with(|| Message::new(new_id(), now));
        message.add(item, now <= message.created_unix + BURST_LONGEST);
        if message.attempts == 0 {
            message.due_unix = (message.created_unix + BURST_LONGEST).min(now + BURST_PAUSE);
        } else if !message.refused {
            message.due_unix = message.due_unix.min(now + BURST_PAUSE);
        }
        self.drop_empty();
    }

    fn drop_empty(&mut self) {
        let is_empty = |message: &mut Message| message.items.is_empty() && message.left_out == 0;
        if let Some(message) = self.waiting.take_if(is_empty)
            && message.attempts > 0
        {
            self.emptied.push(message.id);
        }
    }

    /// When the next message goes out.
    pub fn due_unix(&self, now: i64) -> Option<i64> {
        let message = self.waiting.as_ref()?;
        if self.sending.is_some() {
            return None;
        }
        let recent = || {
            let sent = self.sent_unix.iter();
            sent.filter(move |&&sent| now - sent < LIMIT_WINDOW)
        };
        let over = recent().count().checked_sub(MOST_IN_TEN_MINUTES);
        let free = over.and_then(|over| recent().nth(over));
        let free = free.map_or(i64::MIN, |sent| sent + LIMIT_WINDOW);
        Some(message.due_unix.max(free))
    }

    /// Hands over the message that is due. Save the progress before it is sent.
    pub fn begin(&mut self, now: i64) -> Option<Message> {
        if self.due_unix(now)? > now {
            return None;
        }
        self.changed = true;
        self.sending = self.waiting.take();
        self.sending.clone()
    }

    /// Records how the message from [`Self::begin`] went. `None` when it was taken back in
    /// the meantime, because the channel was turned off.
    pub fn finish(
        &mut self,
        outcome: Outcome,
        now: i64,
        new_id: &dyn Fn() -> String,
    ) -> Option<Finished> {
        let mut message = self.sending.take()?;
        self.changed = true;
        message.attempts += 1;
        Some(match outcome {
            Outcome::Sent => {
                self.sent_unix.push_back(now);
                while self.sent_unix.len() > MOST_IN_TEN_MINUTES {
                    self.sent_unix.pop_front();
                }
                message.error.clear();
                Finished::Sent(message)
            }
            Outcome::NotWanted => {
                if message.attempts > 1 {
                    self.emptied.push(message.id.clone());
                }
                Finished::NotWanted(message)
            }
            Outcome::Failed(failure) => {
                message.error = failure.error;
                message.refused = failure.refused;
                message.reached = failure.reached;
                let is_new = |item: &Item| now - item.queued_unix < GIVE_UP_AFTER;
                let (new, old): (Vec<Item>, Vec<Item>) = message.items.drain(..).partition(is_new);
                if old.is_empty() {
                    message.items = new;
                    message.due_unix = now + message.pause();
                    self.put_back(message.clone(), now);
                    return Some(Finished::Waiting(self.waiting.clone().unwrap_or(message)));
                }
                if !new.is_empty() {
                    let mut rest = Message {
                        id: new_id(),
                        items: new,
                        created_unix: now,
                        ..message.clone()
                    };
                    rest.due_unix = now + rest.pause();
                    self.put_back(rest, now);
                }
                message.items = old;
                Finished::GaveUp(message)
            }
        })
    }

    /// Joins a message that did not go out with what came in the meantime.
    fn put_back(&mut self, mut message: Message, now: i64) {
        if let Some(newer) = self.waiting.take() {
            message.left_out += newer.left_out;
            for item in newer.items {
                message.add(item, false);
            }
            if !message.refused {
                message.due_unix = message.due_unix.min(now + BURST_PAUSE).max(newer.due_unix);
            }
        }
        self.waiting = Some(message);
        self.changed = true;
    }

    /// The settings of the channel changed, so a message that was refused goes out at once.
    pub fn try_now(&mut self, now: i64) {
        if let Some(message) = self.waiting.as_mut().filter(|message| message.attempts > 0) {
            message.due_unix = now;
            message.refused = false;
            self.changed = true;
        }
    }

    /// The channel was turned off. Returns the message that had been tried and will not be
    /// sent any more.
    pub fn stop(&mut self) -> Option<Message> {
        let waiting = self.waiting.take().or_else(|| self.sending.take());
        let sent_unix = std::mem::take(&mut self.sent_unix);
        *self = Self {
            sent_unix,
            changed: true,
            ..Self::default()
        };
        waiting.filter(|message| message.attempts > 0)
    }

    /// The channel was turned on.
    pub fn resume(&mut self, now: i64) {
        self.since_unix = now;
        self.changed = true;
    }
}
