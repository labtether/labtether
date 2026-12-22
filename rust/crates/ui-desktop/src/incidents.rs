//! What a person does with incidents on the Alerts page, and what the Hub answers.

use gpui::{AppContext, Context, Entity, Subscription, Window};
use labtether_ui_kit::{TextInput, TextInputEvent};
use labtether_ui_state::incidents::{
    IncidentDialog, IncidentEdit, IncidentFilter, IncidentForm, IncidentRequest, IncidentTexts,
    IncidentsAnswer, MAX_FOLLOW_UPS,
};
use labtether_ui_state::{Dialog, HubFailure, Page, Target, ToastLevel};

use crate::DesktopShell;
use crate::live_incidents::{IncidentCommand, IncidentLook, IncidentUpdate};

const NO_HUB: &str = "Not connected to a Hub.";

/// The text fields of the open dialog. They go when the next one opens.
pub(crate) struct IncidentInputs {
    pub title: Entity<TextInput>,
    pub summary: Entity<TextInput>,
    pub root_cause: Entity<TextInput>,
    /// The last one is always empty, for one more.
    pub follow_ups: Vec<Entity<TextInput>>,
    pub lessons_learned: Entity<TextInput>,
    subscriptions: Vec<Subscription>,
}

impl IncidentInputs {
    fn new(texts: &IncidentTexts, cx: &mut Context<DesktopShell>) -> Self {
        let mut subscriptions = Vec::new();
        let mut field = |id: &'static str, label: &'static str| {
            let input = cx.new(|cx| TextInput::new(id, label, cx));
            subscriptions.push(cx.subscribe(&input, DesktopShell::incident_typed));
            input
        };
        let mut inputs = Self {
            title: field("incident-title", "Title"),
            summary: field("incident-summary", "Description"),
            root_cause: field("incident-cause", "Root cause"),
            lessons_learned: field("incident-lessons", "Lessons learned"),
            follow_ups: Vec::new(),
            subscriptions,
        };
        inputs.show(texts, cx);
        inputs
    }

    fn show(&mut self, texts: &IncidentTexts, cx: &mut Context<DesktopShell>) {
        for (input, text) in [
            (&self.title, &texts.title),
            (&self.summary, &texts.summary),
            (&self.root_cause, &texts.root_cause),
            (&self.lessons_learned, &texts.lessons_learned),
        ] {
            // Setting a text moves the caret, so a field that is right already stays.
            input.update(cx, |input, cx| {
                if input.text() != text {
                    input.set_text(text.clone(), cx);
                }
            });
        }
        for (index, text) in texts.follow_ups.iter().enumerate() {
            if index == self.follow_ups.len() {
                self.add_follow_up(cx);
            }
            self.follow_ups[index].update(cx, |input, cx| input.set_text(text.clone(), cx));
        }
        self.follow_ups.truncate(texts.follow_ups.len());
        self.keep_room(cx);
    }

    fn add_follow_up(&mut self, cx: &mut Context<DesktopShell>) {
        let id = format!("incident-follow-up-{}", self.follow_ups.len());
        let input = cx.new(|cx| TextInput::new(id, "Follow-up", cx));
        self.subscriptions
            .push(cx.subscribe(&input, DesktopShell::incident_typed));
        self.follow_ups.push(input);
    }

    fn keep_room(&mut self, cx: &mut Context<DesktopShell>) {
        let last = self.follow_ups.last();
        let is_full = last.is_none_or(|last| !last.read(cx).text().trim().is_empty());
        if is_full && self.follow_ups.len() < MAX_FOLLOW_UPS {
            self.add_follow_up(cx);
        }
    }

    fn typed(&self, cx: &Context<DesktopShell>) -> IncidentTexts {
        let text = |input: &Entity<TextInput>| input.read(cx).text().to_owned();
        IncidentTexts {
            title: text(&self.title),
            summary: text(&self.summary),
            root_cause: text(&self.root_cause),
            follow_ups: self.follow_ups.iter().map(text).collect(),
            lessons_learned: text(&self.lessons_learned),
        }
    }
}

impl DesktopShell {
    /// Changes between alerts and incidents.
    pub(crate) fn show_incidents(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        self.state.incidents.on_screen = on_screen;
        cx.notify();
    }

    pub(crate) fn filter_incidents(&mut self, filter: IncidentFilter, cx: &mut Context<Self>) {
        self.state.incidents.list.set_filter(filter);
        self.choose_incident(None, cx);
    }

    /// Shows all about one incident, or closes it. A note that was not sent stays with its
    /// incident.
    pub(crate) fn choose_incident(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        let incidents = &mut self.state.incidents;
        let input = &self.inputs.incident_note;
        if let Some(old) = incidents.selected_id().map(str::to_owned) {
            incidents
                .drafts
                .insert(old, input.read(cx).text().to_owned());
        }
        let draft = id.as_ref().and_then(|id| incidents.drafts.remove(id));
        input.update(cx, |input, cx| {
            input.set_text(draft.unwrap_or_default(), cx)
        });
        incidents.select(id);
        cx.notify();
    }

    /// Tells the Hub side which incidents are on screen.
    pub(crate) fn follow_incidents(&mut self) {
        let incidents = &self.state.incidents;
        let on_screen = self.state.active_page == Page::Alerts
            && incidents.on_screen
            && self.state.can("incidents:read");
        let look = on_screen.then(|| IncidentLook {
            selected: incidents.selected_id().map(str::to_owned),
        });
        let Some(session) = &mut self.session else {
            return;
        };
        if session.looked.as_ref() == Some(&look) {
            return;
        }
        // Nothing to stop when nothing was asked for.
        if look.is_some() || session.looked.is_some() {
            session
                .services
                .incidents(IncidentCommand::Look(look.clone()));
        }
        session.looked = Some(look);
    }

    /// Asks for a new incident, about a device when `about` names it and its problem.
    pub(crate) fn new_incident(
        &mut self,
        about: Option<(Target, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut texts = IncidentTexts::default();
        let mut devices = Vec::new();
        if let Some((device, problem)) = about {
            texts.title = format!("{}: {problem}", device.name);
            devices.push(device.id);
        }
        self.open_incident_dialog(IncidentDialog::new(devices), &texts, window, cx);
    }

    pub(crate) fn edit_incident(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(incident) = self.state.incidents.details().cloned() {
            let texts = IncidentTexts::of(&incident);
            self.open_incident_dialog(IncidentDialog::facts(incident), &texts, window, cx);
        }
    }

    pub(crate) fn review_incident(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(incident) = self.state.incidents.details().cloned() {
            let texts = IncidentTexts::of(&incident);
            self.open_incident_dialog(IncidentDialog::review(incident), &texts, window, cx);
        }
    }

    fn open_incident_dialog(
        &mut self,
        dialog: IncidentDialog,
        texts: &IncidentTexts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_review = matches!(dialog.form, IncidentForm::Review(_));
        self.open_dialog(Dialog::Incident(Box::new(dialog)), window, cx);
        let inputs = IncidentInputs::new(texts, cx);
        let first = if is_review {
            &inputs.root_cause
        } else {
            &inputs.title
        };
        first.update(cx, |input, cx| input.focus(window, cx));
        self.inputs.incident = Some(inputs);
    }

    fn incident_dialog_mut(&mut self) -> Option<&mut IncidentDialog> {
        match &mut self.state.dialog {
            Some(Dialog::Incident(dialog)) => Some(dialog),
            _ => None,
        }
    }

    fn incident_typed(
        &mut self,
        _: Entity<TextInput>,
        event: &TextInputEvent,
        cx: &mut Context<Self>,
    ) {
        let TextInputEvent::Changed = event;
        if let Some(dialog) = self.incident_dialog_mut() {
            dialog.error = None;
        }
        if let Some(inputs) = &mut self.inputs.incident {
            inputs.keep_room(cx);
        }
        cx.notify();
    }

    /// A choice in the open dialog.
    pub(crate) fn change_incident_dialog(
        &mut self,
        change: impl FnOnce(&mut IncidentDialog),
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = self.incident_dialog_mut().filter(|it| it.sent.is_none()) {
            change(dialog);
            dialog.error = None;
            cx.notify();
        }
    }

    pub(crate) fn incident_is_sent(&self) -> bool {
        matches!(&self.state.dialog, Some(Dialog::Incident(dialog)) if dialog.sent.is_some())
    }

    /// Enter in a field about incidents, or the main button of their dialog. Returns whether
    /// that is what is on top.
    pub(crate) fn submit_incident(&mut self, cx: &mut Context<Self>) -> bool {
        match &self.state.dialog {
            Some(Dialog::Incident(_)) => self.send_incident_dialog(cx),
            None => self.send_note(cx),
            Some(_) => return false,
        }
        true
    }

    fn send_incident_dialog(&mut self, cx: &mut Context<Self>) {
        let inputs = self.inputs.incident.as_ref();
        let typed = inputs.map(|inputs| inputs.typed(cx)).unwrap_or_default();
        let Some(dialog) = self.incident_dialog_mut().filter(|it| it.sent.is_none()) else {
            return;
        };
        match dialog.request(&typed) {
            Err(reason) => dialog.error = Some(reason),
            Ok(None) => self.state.dialog = None,
            Ok(Some(request)) => match self.send_incident(request) {
                Ok(number) => {
                    if let Some(dialog) = self.incident_dialog_mut() {
                        dialog.sent = Some(number);
                        dialog.error = None;
                    }
                }
                Err(reason) => {
                    if let Some(dialog) = self.incident_dialog_mut() {
                        dialog.error = Some(reason.to_owned());
                    }
                }
            },
        }
        cx.notify();
    }

    pub(crate) fn send_note(&mut self, cx: &mut Context<Self>) {
        let text = self.inputs.incident_note.read(cx).text().trim().to_owned();
        let incidents = &self.state.incidents;
        if let Some(id) = incidents.selected_id().map(str::to_owned)
            && incidents.on_screen
            && !text.is_empty()
        {
            self.request_incident(IncidentRequest::Note { id, text }, cx);
        }
    }

    /// A button about the chosen incident, such as Take.
    pub(crate) fn change_incident(&mut self, edit: IncidentEdit, cx: &mut Context<Self>) {
        let Some(incident) = self.state.incidents.selected() else {
            return;
        };
        let request = IncidentRequest::Change {
            id: incident.id.clone(),
            edit: IncidentEdit {
                revision: Some(incident.revision),
                ..edit
            },
        };
        self.request_incident(request, cx);
    }

    fn request_incident(&mut self, request: IncidentRequest, cx: &mut Context<Self>) {
        let words = request.words();
        if let Err(reason) = self.send_incident(request) {
            let message = format!("Could not {words}. {reason}");
            self.notify_person(ToastLevel::Error, message, cx);
        }
        cx.notify();
    }

    /// One change at a time, so that every one knows the revision that the last one made.
    fn send_incident(&mut self, request: IncidentRequest) -> Result<u64, &'static str> {
        let incidents = &mut self.state.incidents;
        if incidents.sent.is_some() {
            return Err("The Hub has not answered the last change yet.");
        }
        let Some(session) = &self.session else {
            return Err(NO_HUB);
        };
        let number = incidents.next_number();
        let command = IncidentCommand::Send(number, Box::new(request.clone()));
        session.services.incidents(command);
        incidents.sent = Some((number, request));
        Ok(number)
    }

    /// Returns whether there is something new to draw.
    pub(crate) fn incidents_answered(
        &mut self,
        update: IncidentUpdate,
        cx: &mut Context<Self>,
    ) -> bool {
        let incidents = &mut self.state.incidents;
        let mut answered = |answer: IncidentsAnswer| {
            let is_new = incidents.answer != answer;
            incidents.answer = answer;
            is_new
        };
        match update {
            IncidentUpdate::List(list) => self.state.incidents.take_list(list),
            IncidentUpdate::Details(details) => self.state.incidents.take_details(*details),
            IncidentUpdate::Gone(id) => {
                self.state.incidents.forget(&id);
                true
            }
            IncidentUpdate::NotAllowed => answered(IncidentsAnswer::NotAllowed),
            IncidentUpdate::NotListed => answered(IncidentsAnswer::Failed),
            IncidentUpdate::Sent(number, result) => {
                let mine = |sent: &mut (u64, IncidentRequest)| sent.0 == number;
                let Some((_, request)) = self.state.incidents.sent.take_if(mine) else {
                    return false;
                };
                match result {
                    Ok(details) => {
                        let id = details.incident.id.clone();
                        self.state.incidents.take_details(*details);
                        self.incident_saved(number, &request, id, cx);
                    }
                    Err(failure) => self.incident_not_saved(number, &request, &failure, cx),
                }
                true
            }
        }
    }

    fn incident_saved(
        &mut self,
        number: u64,
        request: &IncidentRequest,
        id: String,
        cx: &mut Context<Self>,
    ) {
        if self
            .incident_dialog_mut()
            .is_some_and(|it| it.sent == Some(number))
        {
            self.state.dialog = None;
        }
        match request {
            IncidentRequest::Open(_) => {
                self.state.incidents.list.set_filter(IncidentFilter::Active);
                self.show_incidents(true, cx);
                self.choose_incident(Some(id), cx);
            }
            IncidentRequest::Note { text, .. } => {
                let input = &self.inputs.incident_note;
                let is_same = input.read(cx).text().trim() == text;
                if is_same && self.state.incidents.selected_id() == Some(&id) {
                    input.update(cx, |input, cx| input.set_text("", cx));
                } else {
                    let drafts = &mut self.state.incidents.drafts;
                    drafts.retain(|of, draft| *of != id || draft.trim() != text);
                }
            }
            IncidentRequest::Change { .. } => {}
        }
    }

    fn incident_not_saved(
        &mut self,
        number: u64,
        request: &IncidentRequest,
        failure: &HubFailure,
        cx: &mut Context<Self>,
    ) {
        let reason = self.reason(failure);
        if !self
            .incident_dialog_mut()
            .is_some_and(|it| it.sent == Some(number))
        {
            let message = format!("Could not {}. {reason}", request.words());
            self.notify_person(ToastLevel::Error, message, cx);
            return;
        }
        let newest = self.state.incidents.details().cloned();
        let typed = self.inputs.incident.as_ref().map(|it| it.typed(cx));
        let Some(dialog) = self.incident_dialog_mut() else {
            return;
        };
        dialog.sent = None;
        dialog.error = Some(reason);
        if *failure == HubFailure::IncidentChanged
            && let (Some(newest), Some(typed)) = (newest, typed)
        {
            dialog.error = Some(
                "Someone else changed this incident first. Check it and save again.".to_owned(),
            );
            let texts = dialog.catch_up(&newest, &typed);
            if let Some(inputs) = &mut self.inputs.incident {
                inputs.show(&texts, cx);
            }
        }
    }
}
