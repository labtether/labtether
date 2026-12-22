//! A webhook: where the Hub sends which events, and the secret it signs them with.

use labtether_client_core::record_edits::{RecordDraft, SavedRecord, WebhookDraft};

use super::{Editor, Field, FieldSpec, FormError, Typed, changed, merge, spec};
use crate::{DesktopState, WebhookItem};

/// What the Hub sends, by its own names.
pub const EVENTS: [&str; 4] = [
    "alert.opened",
    "alert.resolved",
    "agent.connected",
    "agent.disconnected",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookForm {
    pub(super) saved: Option<Box<WebhookItem>>,
    /// Which of [`EVENTS`] are chosen.
    pub events: [bool; EVENTS.len()],
    /// Events that this app does not know. They stay.
    others: Vec<String>,
    /// Replaces the secret of a saved webhook. A new webhook always gets one.
    pub new_secret: bool,
    /// The answer with the secret, which the Hub sends once.
    pub created: Option<SavedRecord>,
}

impl Default for WebhookForm {
    fn default() -> Self {
        Self {
            saved: None,
            events: [true, true, false, false],
            others: Vec::new(),
            new_secret: false,
            created: None,
        }
    }
}

impl From<&WebhookItem> for WebhookForm {
    fn from(webhook: &WebhookItem) -> Self {
        // A webhook without a list of events gets all of them.
        let all = webhook.events.is_empty() || webhook.events.iter().any(|event| event == "*");
        let holds = |filter: &str, event: &str| {
            let area = filter.strip_suffix('*');
            filter == event
                || area.is_some_and(|area| event.starts_with(area))
                || (filter == "alert.firing" && event == "alert.opened")
        };
        let events = EVENTS.map(|event| all || webhook.events.iter().any(|it| holds(it, event)));
        let unknown = |filter: &&String| !EVENTS.iter().any(|event| holds(filter, event));
        Self {
            events,
            others: webhook.events.iter().filter(unknown).cloned().collect(),
            saved: Some(Box::new(webhook.clone())),
            new_secret: false,
            created: None,
        }
    }
}

impl WebhookForm {
    pub const fn is_new(&self) -> bool {
        self.saved.is_none()
    }

    pub fn toggle(&mut self, event: usize) {
        if let Some(chosen) = self.events.get_mut(event) {
            *chosen = !*chosen;
        }
    }

    fn event_names(&self) -> Vec<String> {
        let chosen = EVENTS.iter().zip(self.events).filter(|(_, on)| *on);
        let chosen = chosen.map(|(event, _)| (*event).to_owned());
        chosen.chain(self.others.iter().cloned()).collect()
    }
}

impl Editor for WebhookForm {
    fn noun(&self) -> &'static str {
        "webhook"
    }

    fn saved(&self) -> Option<(&str, &str)> {
        let saved = self.saved.as_ref()?;
        Some((&saved.id, &saved.name))
    }

    fn fields(&self) -> Vec<FieldSpec> {
        if self.created.is_some() {
            return Vec::new();
        }
        vec![
            spec(Field::Name, "Name", "Discord"),
            spec(
                Field::Address,
                "Address",
                "https://hooks.example.com/labtether",
            ),
        ]
    }

    fn texts(&self) -> Vec<(Field, String)> {
        let Some(saved) = &self.saved else {
            return Vec::new();
        };
        vec![
            (Field::Name, saved.name.clone()),
            (Field::Address, saved.url.clone()),
        ]
    }

    fn draft(&self, typed: Typed) -> Result<RecordDraft, FormError> {
        let saved = self.saved.as_deref();
        let name = typed.name()?;
        let url = typed.filled(Field::Address, "Enter an address.")?;
        let events = self.event_names();
        if events.is_empty() {
            // The Hub takes no events for all events.
            return Err(FormError::at(Field::Events, "Choose at least one event."));
        }
        let untouched = saved.is_some_and(|saved| Self::from(saved).events == self.events);
        Ok(RecordDraft::Webhook(WebhookDraft {
            version: saved.map(|it| it.version.clone()),
            name: changed(name, saved.map(|it| &it.name)),
            url: changed(url, saved.map(|it| &it.url)),
            events: (!untouched).then_some(events),
            make_secret: self.is_new() || self.new_secret,
        }))
    }

    fn catch_up(&mut self, state: &DesktopState, _typed: Typed) {
        let Some(saved) = &self.saved else {
            return;
        };
        let mut webhooks = state.automation.webhooks.iter();
        let Some(now) = webhooks.find(|webhook| webhook.id == saved.id) else {
            return;
        };
        let (before, now) = (Self::from(&**saved), Self::from(now));
        for (event, mine) in self.events.iter_mut().enumerate() {
            merge(mine, before.events[event], now.events[event]);
        }
        self.others = now.others;
        self.saved = now.saved;
    }

    fn place_of(&self, hub_field: &str) -> Option<Field> {
        match hub_field {
            "url" => Some(Field::Address),
            "events" => Some(Field::Events),
            _ => None,
        }
    }
}
