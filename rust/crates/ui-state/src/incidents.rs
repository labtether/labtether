//! Incidents: alerts that belong together, next to the alerts on the Alerts page.

use std::collections::HashMap;

pub use labtether_client_core::incidents::{
    IncidentAlert, IncidentDetails, IncidentEdit, IncidentEvent, IncidentRecord, NewIncident,
};

use crate::{RowFilter, Rows, title_case};

/// From calm to urgent, by the Hub's names.
pub const SEVERITIES: [&str; 4] = ["low", "medium", "high", "critical"];
/// The Hub takes this many follow-ups.
pub const MAX_FOLLOW_UPS: usize = 50;

/// Which incidents the list shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IncidentFilter {
    #[default]
    Active,
    Resolved,
}

pub fn is_resolved(incident: &IncidentRecord) -> bool {
    incident.status == "resolved"
}

impl RowFilter<IncidentRecord> for IncidentFilter {
    fn shows(&self, incident: &IncidentRecord) -> bool {
        is_resolved(incident) == (*self == Self::Resolved)
    }
}

/// What the Hub said when it was asked for the list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IncidentsAnswer {
    #[default]
    Waiting,
    Here,
    /// This person or key may not see incidents.
    NotAllowed,
    Failed,
}

/// Something a person asks the Hub to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncidentRequest {
    Open(NewIncident),
    Change { id: String, edit: IncidentEdit },
    Note { id: String, text: String },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct IncidentsState {
    /// The Alerts page shows incidents instead of alerts.
    pub on_screen: bool,
    pub list: Rows<IncidentRecord, IncidentFilter>,
    pub answer: IncidentsAnswer,
    /// The change that the Hub has not answered yet.
    pub sent: Option<(u64, IncidentRequest)>,
    /// Notes that were typed and not sent, by incident.
    pub drafts: HashMap<String, String>,
    selected_id: Option<String>,
    details: Option<IncidentDetails>,
    numbers: u64,
}

impl IncidentRequest {
    /// What did not work, for "Could not take the incident."
    pub fn words(&self) -> &'static str {
        let edit = match self {
            Self::Open(_) => return "open the incident",
            Self::Note { .. } => return "add the note",
            Self::Change { edit, .. } => edit,
        };
        match (edit.status.as_deref(), edit.assigned_to_me) {
            (Some("resolved"), _) => "resolve the incident",
            (Some(_), _) => "reopen the incident",
            (None, Some(true)) => "take the incident",
            (None, Some(false)) => "give back the incident",
            (None, None) => "save the incident",
        }
    }
}

impl IncidentsState {
    pub fn select(&mut self, id: Option<String>) {
        if self.details.as_ref().map(|open| &open.incident.id) != id.as_ref() {
            self.details = None;
        }
        self.selected_id = id;
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.selected_id.as_deref()
    }

    /// All about the chosen incident, once the Hub has sent it.
    pub const fn details(&self) -> Option<&IncidentDetails> {
        self.details.as_ref()
    }

    /// The chosen incident. The list knows it before its details are here.
    pub fn selected(&self) -> Option<&IncidentRecord> {
        let id = self.selected_id()?;
        let known = self.details.as_ref().map(|open| &open.incident);
        known.or_else(|| self.list.iter().find(|incident| incident.id == id))
    }

    pub fn next_number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    /// Returns whether anything is new.
    pub fn take_list(&mut self, incidents: Vec<IncidentRecord>) -> bool {
        let is_new = self.answer != IncidentsAnswer::Here || *self.list != *incidents;
        self.answer = IncidentsAnswer::Here;
        if is_new {
            self.list.set_items(incidents);
        }
        is_new
    }

    /// Takes the newest of one incident, which may be one that the list does not have yet.
    /// Returns whether anything is new.
    pub fn take_details(&mut self, details: IncidentDetails) -> bool {
        let mut changed = false;
        let known = self.list.iter().position(|it| it.id == details.incident.id);
        if known.is_none_or(|place| self.list[place] != details.incident) {
            let mut items = self.list.to_vec();
            match known {
                Some(place) => items[place] = details.incident.clone(),
                None => items.insert(0, details.incident.clone()),
            }
            self.list.set_items(items);
            changed = true;
        }
        if self.selected_id() == Some(&details.incident.id)
            && self.details.as_ref() != Some(&details)
        {
            self.details = Some(details);
            changed = true;
        }
        changed
    }

    /// The incident with this ID does not exist any more.
    pub fn forget(&mut self, id: &str) {
        let left = self.list.iter().filter(|it| it.id != id).cloned().collect();
        self.list.set_items(left);
        if self.selected_id() == Some(id) {
            self.select(None);
        }
    }
}

/// What the open dialog is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncidentForm {
    New,
    /// Title, description, severity and devices of this one.
    Facts(Box<IncidentDetails>),
    /// What was learned, after it is over.
    Review(Box<IncidentDetails>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncidentDialog {
    pub form: IncidentForm,
    pub severity: String,
    pub devices: Vec<String>,
    /// The request that the Hub has not answered yet.
    pub sent: Option<u64>,
    pub error: Option<String>,
}

/// What stands in the text fields of the dialog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncidentTexts {
    pub title: String,
    pub summary: String,
    pub root_cause: String,
    pub follow_ups: Vec<String>,
    pub lessons_learned: String,
}

impl IncidentTexts {
    /// As a field shows them. A text that came over the API may have several lines, a field
    /// has one.
    pub fn of(incident: &IncidentDetails) -> Self {
        Self {
            title: one_line(&incident.incident.title),
            summary: one_line(&incident.incident.summary),
            root_cause: one_line(&incident.root_cause),
            follow_ups: incident
                .action_items
                .iter()
                .map(|it| one_line(it))
                .collect(),
            lessons_learned: one_line(&incident.lessons_learned),
        }
    }

    fn tidy(&self) -> Self {
        let follow_ups = self.follow_ups.iter().map(|item| one_line(item));
        Self {
            title: one_line(&self.title),
            summary: one_line(&self.summary),
            root_cause: one_line(&self.root_cause),
            follow_ups: follow_ups.filter(|item| !item.is_empty()).collect(),
            lessons_learned: one_line(&self.lessons_learned),
        }
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl IncidentDialog {
    pub fn new(devices: Vec<String>) -> Self {
        Self::with(IncidentForm::New, "medium".to_owned(), devices)
    }

    pub fn facts(incident: IncidentDetails) -> Self {
        let record = &incident.incident;
        let (severity, devices) = (record.severity.clone(), record.device_ids.clone());
        Self::with(IncidentForm::Facts(Box::new(incident)), severity, devices)
    }

    pub fn review(incident: IncidentDetails) -> Self {
        Self::with(
            IncidentForm::Review(Box::new(incident)),
            String::new(),
            Vec::new(),
        )
    }

    const fn with(form: IncidentForm, severity: String, devices: Vec<String>) -> Self {
        Self {
            form,
            severity,
            devices,
            sent: None,
            error: None,
        }
    }

    pub const fn title(&self) -> &'static str {
        match &self.form {
            IncidentForm::New => "New incident",
            IncidentForm::Facts(_) => "Edit incident",
            IncidentForm::Review(_) => "Review",
        }
    }

    pub const fn submit_label(&self) -> &'static str {
        match &self.form {
            IncidentForm::New => "Create",
            IncidentForm::Facts(_) | IncidentForm::Review(_) => "Save",
        }
    }

    pub fn toggle(&mut self, device: &str) {
        match self.devices.iter().position(|known| known == device) {
            Some(place) => {
                self.devices.remove(place);
            }
            None => self.devices.push(device.to_owned()),
        }
    }

    /// What to send, or why it cannot be sent. An edit holds only what this person changed.
    /// `None` when nothing is different.
    pub fn request(&self, typed: &IncidentTexts) -> Result<Option<IncidentRequest>, String> {
        let typed = typed.tidy();
        if typed.title.is_empty() && !matches!(self.form, IncidentForm::Review(_)) {
            return Err("Enter a title.".to_owned());
        }
        let changed = |new: String, old: &str| (new != old).then_some(new);
        let (base, edit) = match &self.form {
            IncidentForm::New => {
                return Ok(Some(IncidentRequest::Open(NewIncident {
                    title: typed.title,
                    summary: typed.summary,
                    severity: self.severity.clone(),
                    device_ids: self.devices.clone(),
                })));
            }
            IncidentForm::Facts(base) => {
                let (old, record) = (IncidentTexts::of(base), &base.incident);
                let devices = self.devices != record.device_ids;
                let edit = IncidentEdit {
                    title: changed(typed.title, &old.title),
                    summary: changed(typed.summary, &old.summary),
                    severity: changed(self.severity.clone(), &record.severity),
                    device_ids: devices.then(|| self.devices.clone()),
                    ..IncidentEdit::default()
                };
                (base, edit)
            }
            IncidentForm::Review(base) => {
                let old = IncidentTexts::of(base);
                let follow_ups = typed.follow_ups != old.follow_ups;
                let edit = IncidentEdit {
                    root_cause: changed(typed.root_cause, &old.root_cause),
                    action_items: follow_ups.then_some(typed.follow_ups),
                    lessons_learned: changed(typed.lessons_learned, &old.lessons_learned),
                    ..IncidentEdit::default()
                };
                (base, edit)
            }
        };
        if edit == IncidentEdit::default() {
            return Ok(None);
        }
        Ok(Some(IncidentRequest::Change {
            id: base.incident.id.clone(),
            edit: IncidentEdit {
                revision: Some(base.incident.revision),
                ..edit
            },
        }))
    }

    /// Somebody else saved the incident in the meantime. What this person did not touch
    /// follows, and what they typed stays, so saving again changes only that.
    pub fn catch_up(&mut self, now: &IncidentDetails, typed: &IncidentTexts) -> IncidentTexts {
        let (IncidentForm::Facts(base) | IncidentForm::Review(base)) = &mut self.form else {
            return typed.clone();
        };
        let (old, new, tidy) = (
            IncidentTexts::of(base),
            IncidentTexts::of(now),
            typed.tidy(),
        );
        let follow = |typed: &String, tidy: String, old: String, new: String| {
            if tidy == old { new } else { typed.clone() }
        };
        let texts = IncidentTexts {
            title: follow(&typed.title, tidy.title, old.title, new.title),
            summary: follow(&typed.summary, tidy.summary, old.summary, new.summary),
            root_cause: follow(
                &typed.root_cause,
                tidy.root_cause,
                old.root_cause,
                new.root_cause,
            ),
            follow_ups: if tidy.follow_ups == old.follow_ups {
                new.follow_ups
            } else {
                typed.follow_ups.clone()
            },
            lessons_learned: follow(
                &typed.lessons_learned,
                tidy.lessons_learned,
                old.lessons_learned,
                new.lessons_learned,
            ),
        };
        if self.severity == base.incident.severity {
            self.severity.clone_from(&now.incident.severity);
        }
        if self.devices == base.incident.device_ids {
            self.devices.clone_from(&now.incident.device_ids);
        }
        **base = now.clone();
        texts
    }
}

/// "Critical", from the Hub's "critical".
pub fn severity_label(severity: &str) -> String {
    title_case(severity)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn incident() -> IncidentDetails {
        IncidentDetails {
            incident: IncidentRecord {
                id: "inc-1".to_owned(),
                title: "nas01 offline".to_owned(),
                summary: "Two lines\nof text".to_owned(),
                severity: "high".to_owned(),
                revision: 3,
                ..IncidentRecord::default()
            },
            action_items: vec!["Buy a disk".to_owned()],
            ..IncidentDetails::default()
        }
    }

    /// Risk: saving a review again after a conflict throws away what the other person wrote,
    /// or an edit changes a field that nobody touched.
    #[test]
    fn a_second_save_keeps_the_work_of_both_people() {
        let before = incident();
        let mut dialog = IncidentDialog::review(before.clone());
        let mut typed = IncidentTexts::of(&before);
        assert_eq!(dialog.request(&typed), Ok(None));
        typed.lessons_learned = "Test the alarm".to_owned();

        let mut now = before;
        now.root_cause = "Full pool".to_owned();
        now.action_items.push("Add an alert".to_owned());
        now.incident.revision = 4;
        let shown = dialog.catch_up(&now, &typed);
        assert_eq!(shown.root_cause, "Full pool");
        assert_eq!(shown.follow_ups.len(), 2);
        let expected = IncidentEdit {
            revision: Some(4),
            lessons_learned: Some("Test the alarm".to_owned()),
            ..IncidentEdit::default()
        };
        let Ok(Some(IncidentRequest::Change { edit, .. })) = dialog.request(&shown) else {
            panic!("a change");
        };
        assert_eq!(edit, expected);
    }
}
