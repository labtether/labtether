//! The forms for what a person keeps on the Hub: saved actions, schedules, webhooks, services,
//! health checks, alert rules, links between devices and connections to other servers. Each one
//! adds a record or changes one.
//!
//! A form for a change starts from the saved record. It sends only what is different, and the
//! version that the person saw, so that nobody takes back what somebody else saved meanwhile.

mod action;
mod alert_rule;
mod connection;
mod console;
mod health_check;
mod link;
mod pick;
mod schedule;
mod service;
mod webhook;

use labtether_client_core::connections::ConnectionTest;
use labtether_client_core::consoles::ConsoleTest;
use labtether_client_core::record_edits::{RecordDraft, SavedRecord};

pub use action::{ActionForm, StepDraft};
pub use alert_rule::{AlertRuleForm, WAITS};
pub use connection::{CertificateCheck, ConnectionForm};
pub use console::{BAUD_RATES, CIPHER_SUITES, ConsoleForm};
pub use health_check::{HealthCheckForm, INTERVALS};
pub use link::LinkForm;
pub use pick::{Choice, Slot};
pub use schedule::{Job, ScheduleForm, WEEKDAYS, When};
pub use service::ServiceForm;
pub use webhook::{EVENTS, WebhookForm};

use super::{Field, FieldSpec, FormError, FormRequest, spec};
use crate::DesktopState;

/// What stands in the text fields of the form.
#[derive(Clone, Copy)]
pub struct Typed<'a>(pub &'a dyn Fn(Field) -> String);

impl Typed<'_> {
    fn text(self, field: Field) -> String {
        (self.0)(field).trim().to_owned()
    }

    fn filled(self, field: Field, missing: &str) -> Result<String, FormError> {
        match self.text(field) {
            text if text.is_empty() => Err(FormError::at(field, missing)),
            text => Ok(text),
        }
    }

    fn name(self) -> Result<String, FormError> {
        self.filled(Field::Name, "Enter a name.")
    }
}

/// What every form in this module does.
trait Editor {
    /// Such as "schedule".
    fn noun(&self) -> &'static str;
    /// ID and name of the saved record. `None` for a new one.
    fn saved(&self) -> Option<(&str, &str)>;
    /// The text fields that show now, top to bottom.
    fn fields(&self) -> Vec<FieldSpec>;
    /// What the saved record puts in the text fields.
    fn texts(&self) -> Vec<(Field, String)>;
    fn draft(&self, typed: Typed) -> Result<RecordDraft, FormError>;
    /// Takes over what somebody else saved in the meantime. Choices that this person made stay.
    fn catch_up(&mut self, state: &DesktopState, typed: Typed);
    /// What is chosen in the list that belongs to `slot`.
    fn chosen(&self, _slot: Slot) -> Vec<&str> {
        Vec::new()
    }
    fn pick(&mut self, _slot: Slot, _id: &str) {}
    /// The place in the form that the Hub means by the name of a field.
    fn place_of(&self, hub_field: &str) -> Option<Field>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordKind {
    Action(ActionForm),
    Schedule(ScheduleForm),
    Webhook(WebhookForm),
    Service(ServiceForm),
    HealthCheck(HealthCheckForm),
    AlertRule(AlertRuleForm),
    Link(LinkForm),
    Connection(ConnectionForm),
    Console(ConsoleForm),
}

macro_rules! each {
    ($kind:expr, $form:ident => $call:expr) => {
        match $kind {
            RecordKind::Action($form) => $call,
            RecordKind::Schedule($form) => $call,
            RecordKind::Webhook($form) => $call,
            RecordKind::Service($form) => $call,
            RecordKind::HealthCheck($form) => $call,
            RecordKind::AlertRule($form) => $call,
            RecordKind::Link($form) => $call,
            RecordKind::Connection($form) => $call,
            RecordKind::Console($form) => $call,
        }
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordForm {
    pub kind: RecordKind,
    /// The list that is open to choose from.
    pub picking: Option<Slot>,
}

impl From<RecordKind> for RecordForm {
    fn from(kind: RecordKind) -> Self {
        Self {
            kind,
            picking: None,
        }
    }
}

impl RecordForm {
    pub(super) fn title(&self) -> String {
        if let RecordKind::Webhook(form) = &self.kind
            && form.created.is_some()
        {
            return "Webhook secret".to_owned();
        }
        each!(&self.kind, form => match form.saved() {
            Some((_, name)) => format!("Edit {name}"),
            None if adds(&self.kind) => format!("Add {}", form.noun()),
            None => format!("New {}", form.noun()),
        })
    }

    pub(super) const fn submit_label(&self) -> Option<&'static str> {
        match &self.kind {
            RecordKind::Webhook(form) if form.created.is_some() => None,
            kind if is_new(kind) && adds(kind) => Some("Add"),
            kind if is_new(kind) => Some("Create"),
            _ => Some("Save"),
        }
    }

    pub(super) fn fields(&self) -> Vec<FieldSpec> {
        let mut fields = each!(&self.kind, form => form.fields());
        if let Some(slot) = self.picking {
            fields.push(slot.search());
        }
        fields
    }

    /// What the saved record puts in the text fields.
    pub fn texts(&self) -> Vec<(Field, String)> {
        each!(&self.kind, form => form.texts())
    }

    pub(super) fn request(&self, typed: Typed) -> Result<FormRequest, FormError> {
        let draft = each!(&self.kind, form => form.draft(typed))?;
        Ok(FormRequest::SaveRecord {
            id: each!(&self.kind, form => form.saved().map(|(id, _)| id.to_owned())),
            name: match self.kind {
                RecordKind::Link(_) => "the link".to_owned(),
                _ => typed.text(Field::Name),
            },
            draft,
        })
    }

    pub fn catch_up(&mut self, state: &DesktopState, typed: Typed) {
        each!(&mut self.kind, form => form.catch_up(state, typed));
    }

    pub fn chosen(&self, slot: Slot) -> Vec<&str> {
        each!(&self.kind, form => form.chosen(slot))
    }

    /// Opens the list of `slot`, or closes it.
    pub fn toggle_list(&mut self, slot: Slot) {
        self.picking = (self.picking != Some(slot)).then_some(slot);
    }

    /// Takes a row of the open list. A list for one choice closes then.
    pub fn pick(&mut self, id: &str) {
        let Some(slot) = self.picking else {
            return;
        };
        each!(&mut self.kind, form => form.pick(slot, id));
        if !slot.takes_many() {
            self.picking = None;
        }
    }

    /// The rows of the open list that hold `query`.
    pub fn choices(&self, state: &DesktopState, query: &str) -> Vec<Choice> {
        let every = matches!(self.kind, RecordKind::AlertRule(_));
        let slot = self.picking;
        let mut rows = slot.map_or_else(Vec::new, |slot| pick::choices(state, slot, every, query));
        if let (RecordKind::Link(link), Some(Slot::OtherDevice)) = (&self.kind, slot) {
            rows.retain(|row| link.source.as_ref() != Some(&row.id));
        }
        rows
    }

    /// Whether the form shows a problem at `field` itself.
    pub fn shows(&self, field: Field) -> bool {
        match field {
            Field::Steps | Field::Chosen(Slot::Step(_)) => {
                matches!(self.kind, RecordKind::Action(_))
            }
            Field::Events => matches!(self.kind, RecordKind::Webhook(_)),
            Field::Chosen(slot) => match (&self.kind, slot) {
                (RecordKind::Schedule(form), Slot::Action) => form.job == Job::Action,
                (RecordKind::Schedule(form), Slot::Targets) => form.job == Job::Command,
                (kind, Slot::Device) => matches!(
                    kind,
                    RecordKind::Service(_)
                        | RecordKind::AlertRule(_)
                        | RecordKind::Link(_)
                        | RecordKind::Console(_)
                ),
                (kind, Slot::OtherDevice) => matches!(kind, RecordKind::Link(_)),
                _ => false,
            },
            _ => self.fields().iter().any(|spec| spec.field == field),
        }
    }

    /// Where to show what the Hub said about one of its fields.
    pub fn place_of(&self, hub_field: &str) -> Option<Field> {
        let place = match hub_field {
            "name" => Some(Field::Name),
            "description" => Some(Field::Description),
            _ => each!(&self.kind, form => form.place_of(hub_field)),
        };
        place.filter(|&field| self.shows(field))
    }

    /// Keeps a secret that the Hub sends once. Returns whether there is something to show.
    pub(super) fn take_answer(&mut self, saved: &SavedRecord) -> bool {
        match (&mut self.kind, &saved.secret) {
            (RecordKind::Webhook(form), Some(_)) => {
                form.created = Some(saved.clone());
                true
            }
            _ => false,
        }
    }

    /// Whether the server or console can be tried before the form is saved.
    pub const fn can_test(&self) -> bool {
        matches!(
            self.kind,
            RecordKind::Connection(_) | RecordKind::Console(_)
        )
    }

    /// Keeps what a test of the console found. Returns the problem and its place, if any.
    pub(super) fn take_console_test(&mut self, test: &ConsoleTest) -> Option<FormError> {
        if let RecordKind::Console(form) = &mut self.kind {
            form.test = Some(test.clone());
        }
        if test.ok {
            return None;
        }
        let why = test
            .error
            .as_deref()
            .unwrap_or("The console did not answer.");
        let field = test.field.as_deref().and_then(|name| self.place_of(name));
        Some(FormError {
            field,
            message: why.to_owned(),
        })
    }

    /// Keeps what a test of the connection found. Returns the problem and its place, if any.
    pub(super) fn take_test(&mut self, test: &ConnectionTest) -> Option<FormError> {
        if let RecordKind::Connection(form) = &mut self.kind {
            form.test = Some(test.clone());
        }
        if test.ok {
            return None;
        }
        let why = test
            .error
            .as_deref()
            .unwrap_or("The server did not answer.");
        let field = test.field.as_deref().and_then(|name| self.place_of(name));
        Some(FormError {
            field,
            message: why.to_owned(),
        })
    }

    /// A test says nothing any more once the form has changed or is sent again.
    pub fn forget_test(&mut self) {
        match &mut self.kind {
            RecordKind::Connection(form) => form.test = None,
            RecordKind::Console(form) => form.test = None,
            _ => {}
        }
    }
}

/// Whether the thing exists already, and LabTether only gets to know it.
const fn adds(kind: &RecordKind) -> bool {
    matches!(kind, RecordKind::Connection(_) | RecordKind::Console(_))
}

const fn is_new(kind: &RecordKind) -> bool {
    match kind {
        RecordKind::Action(form) => form.saved.is_none(),
        RecordKind::Schedule(form) => form.saved.is_none(),
        RecordKind::Webhook(form) => form.saved.is_none(),
        RecordKind::Service(form) => form.saved.is_none(),
        RecordKind::HealthCheck(form) => form.saved.is_none(),
        RecordKind::AlertRule(form) => form.saved.is_none(),
        RecordKind::Link(form) => form.saved.is_none(),
        RecordKind::Connection(form) => form.is_new(),
        RecordKind::Console(form) => form.is_new(),
    }
}

/// `new` when it has to be sent: for a new record always, for a change when it is different.
fn changed<T: PartialEq>(new: T, saved: Option<&T>) -> Option<T> {
    (saved != Some(&new)).then_some(new)
}

/// What a choice becomes when somebody else saved the record: theirs, unless this person had
/// already chosen something else.
fn merge<T: PartialEq>(mine: &mut T, before: T, now: T) {
    if *mine == before {
        *mine = now;
    }
}

/// Text for a field of one line.
fn one_line(text: &str) -> String {
    let line = text.trim().replace("\r\n", " ");
    line.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests;
