//! The forms that add and change what a person keeps on the Hub: filling them in, their lists
//! to choose from, and what happens when somebody else was faster.

use std::collections::HashMap;

use gpui::{Context, Focusable, Window};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_state::forms::records::{RecordForm, RecordKind, Slot, Typed};
use labtether_ui_state::forms::{Field, Form};

use crate::DesktopShell;

/// The IDs of the text fields that only these forms have.
pub(crate) const fn field_id(field: Field) -> &'static str {
    match field {
        Field::Category => "form-category",
        Field::Command => "form-command",
        Field::Cron => "form-cron",
        Field::HostPort => "form-host-port",
        Field::Limit => "form-limit",
        Field::Minute => "form-minute",
        Field::Time => "form-time",
        Field::Find => "form-find",
        Field::TokenId => "form-token-id",
        Field::Secret => "form-secret",
        Field::Fingerprint => "form-fingerprint",
        _ => "form-other",
    }
}

impl DesktopShell {
    /// Opens a form for a new record, or for a saved one with its text filled in.
    pub(crate) fn open_record(
        &mut self,
        form: impl Into<RecordForm>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = Box::new(form.into());
        let texts = form.texts();
        self.open_form(Form::Record(form), window, cx);
        for (field, text) in texts {
            self.prefill(field, &text, cx);
        }
    }

    /// Opens the form for a saved record, as the app knows it now.
    pub(crate) fn edit_record(
        &mut self,
        kind: Kind,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        fn find<'a, T>(all: &'a [T], id: &str, id_of: fn(&T) -> &str) -> Option<&'a T> {
            all.iter().find(|it| id_of(it) == id)
        }
        let (infra, jobs) = (&self.state.infra, &self.state.automation);
        let form = match kind {
            Kind::Action => {
                find(&jobs.actions, id, |it| &it.id).map(|it| RecordKind::Action(it.into()))
            }
            Kind::Schedule => {
                find(&jobs.schedules, id, |it| &it.id).map(|it| RecordKind::Schedule(it.into()))
            }
            Kind::Webhook => {
                find(&jobs.webhooks, id, |it| &it.id).map(|it| RecordKind::Webhook(it.into()))
            }
            Kind::HealthCheck => find(&jobs.health_checks, id, |it| &it.id)
                .map(|it| RecordKind::HealthCheck(it.into())),
            Kind::AlertRule => {
                find(&jobs.alert_rules, id, |it| &it.id).map(|it| RecordKind::AlertRule(it.into()))
            }
            Kind::Service => {
                let service = infra.services.iter().find(|it| it.id == id);
                service.map(|it| RecordKind::Service(it.into()))
            }
            Kind::Link => infra
                .topology
                .edge(id)
                .map(|it| RecordKind::Link(it.into())),
            Kind::Connection => find(&self.state.admin.connections, id, |it| &it.id)
                .map(|it| RecordKind::Connection(it.into())),
            Kind::Console => find(&self.state.admin.consoles, id, |it| &it.id)
                .map(|it| RecordKind::Console(it.into())),
        };
        if let Some(form) = form {
            self.open_record(form, window, cx);
        }
    }

    fn record_form(&mut self) -> Option<&mut RecordForm> {
        match &mut self.state.form_mut()?.form {
            Form::Record(form) => Some(form),
            _ => None,
        }
    }

    /// Adds the text fields that a choice made visible, with what the saved record says there. The
    /// others can mean something else after the choice.
    pub(crate) fn show_new_fields(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.state.form_mut() else {
            return;
        };
        let fields = open.form.fields();
        let texts = match &open.form {
            Form::Record(form) => form.texts(),
            _ => Vec::new(),
        };
        let inputs = self.form_inputs.get_or_insert_default();
        let mut added = Vec::new();
        for spec in fields {
            if let Some(input) = inputs.get(spec.field) {
                input.update(cx, |input, cx| {
                    input.rename(spec.label, spec.placeholder, cx)
                });
            } else {
                inputs.add(spec, cx);
                added.push(spec.field);
            }
        }
        for (field, text) in texts {
            if added.contains(&field) {
                self.prefill(field, &text, cx);
            }
        }
    }

    /// Opens the list for a choice and puts the keyboard in its search, or closes the list.
    pub(crate) fn toggle_form_list(
        &mut self,
        slot: Slot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let toggle = |form: &mut Form| {
            if let Form::Record(form) = form {
                form.toggle_list(slot);
            }
        };
        self.change_form(toggle, cx);
        self.prefill(Field::Find, "", cx);
        self.focus_after_list(window, cx);
    }

    /// Takes a row of the open list.
    pub(crate) fn pick_in_form(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let pick = |form: &mut Form| {
            if let Form::Record(form) = form {
                form.pick(id);
            }
        };
        self.change_form(pick, cx);
        self.focus_after_list(window, cx);
    }

    /// The search of an open list has the keyboard. Without a list the dialog has it, because
    /// the search field is gone.
    fn focus_after_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picking = self
            .record_form()
            .is_some_and(|form| form.picking.is_some());
        let inputs = self.form_inputs.as_ref();
        match inputs.and_then(|inputs| inputs.get(Field::Find)) {
            Some(find) if picking => find.clone().update(cx, |input, cx| input.focus(window, cx)),
            _ => window.focus(&self.dialog_focus, cx),
        }
    }

    /// Escape in an open list. Returns whether there was one.
    pub(crate) fn close_form_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(slot) = self.record_form().and_then(|form| form.picking) else {
            return false;
        };
        self.toggle_form_list(slot, window, cx);
        true
    }

    /// Enter in a text field. In the search of a list it takes the first row, everywhere else
    /// it sends the form.
    pub(crate) fn enter_in_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inputs = self.form_inputs.as_ref();
        let find = inputs.and_then(|inputs| inputs.get(Field::Find));
        let query = find
            .filter(|find| find.focus_handle(cx).is_focused(window))
            .map(|find| find.read(cx).text().to_owned());
        let picking = self
            .record_form()
            .is_some_and(|form| form.picking.is_some());
        let Some(query) = query.filter(|_| picking) else {
            return self.submit_form(cx);
        };
        if query.trim().is_empty() {
            return;
        }
        let Some(form) = self.record_form().cloned() else {
            return;
        };
        if let Some(first) = form.choices(&self.state, &query).first() {
            self.pick_in_form(&first.id, window, cx);
        }
    }

    /// Somebody else saved the record in the meantime. What this person did not touch follows,
    /// and what they typed or chose stays, so saving again changes only that.
    pub(crate) fn catch_up_record(&mut self, cx: &mut Context<Self>) {
        let Some(mut form) = self.record_form().cloned() else {
            return;
        };
        let typed = self.typed_texts(cx).unwrap_or_default();
        let before: HashMap<Field, String> = form.texts().into_iter().collect();
        let read = |field| typed.get(&field).cloned().unwrap_or_default();
        form.catch_up(&self.state, Typed(&read));
        let after = form.texts();
        if let Some(open) = self.record_form() {
            *open = form;
        }
        self.show_new_fields(cx);
        for (field, text) in after {
            let untouched = before
                .get(&field)
                .is_some_and(|old| read(field).trim() == old.trim());
            if untouched {
                self.prefill(field, &text, cx);
            }
        }
    }
}
