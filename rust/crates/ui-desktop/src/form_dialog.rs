//! The forms in dialogs: their text fields, and sending them.

use std::collections::HashMap;

use gpui::{AppContext, Context, Entity, FocusHandle, SharedString, Subscription, Window};
use labtether_ui_kit::{Icon, TextInput, TextInputEvent};
use labtether_ui_state::forms::sign_in::{SignInField, SignInForm};
use labtether_ui_state::forms::{
    AddDevice, ChannelForm, Field, FieldSpec, Form, FormError, FormRequest, GroupForm, OpenForm,
    device_address,
};
use labtether_ui_state::{ChannelRecord, Dialog, GroupItem, pem_from_text};

use crate::DesktopShell;
use crate::clock::Clock;
use crate::record_dialog;
use crate::sign_in_dialog::as_test;

/// The text fields of the open form. They go when the dialog closes, and what was typed, such
/// as a password, goes with them.
#[derive(Default)]
pub(crate) struct FormInputs {
    fields: Vec<(Field, Entity<TextInput>)>,
    /// Has the keyboard first in a form without text fields, so that Enter sends it.
    pub(crate) submit: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl FormInputs {
    pub(crate) fn get(&self, field: Field) -> Option<&Entity<TextInput>> {
        let found = self.fields.iter().find(|(known, _)| *known == field)?;
        Some(&found.1)
    }

    /// Adds a field unless it is there.
    pub(crate) fn add(&mut self, spec: FieldSpec, cx: &mut Context<DesktopShell>) {
        let field = spec.field;
        if self.get(field).is_some() {
            return;
        }
        let input = cx.new(|cx| {
            let input =
                TextInput::new(field_id(field), spec.label, cx).placeholder(spec.placeholder);
            if field == Field::Find {
                input.leading(Icon::Search)
            } else if field.is_code() {
                input.mono()
            } else if field.is_secret() {
                input.masked()
            } else {
                input
            }
        });
        self._subscriptions
            .push(cx.subscribe(&input, move |shell, _, event, cx| {
                let TextInputEvent::Changed = event;
                if let Some(form) = shell.state.form_mut() {
                    form.clear_error_at(field);
                }
                cx.notify();
            }));
        self.fields.push((field, input));
    }

    /// Empties the fields that hold a password, a key or a token.
    pub(crate) fn forget_secrets(&self, cx: &mut Context<DesktopShell>) {
        for (_, input) in self.fields.iter().filter(|(field, _)| field.is_secret()) {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
    }
}

fn field_id(field: Field) -> SharedString {
    let id = match field {
        Field::StepCommand(key) => return format!("form-command-{key}").into(),
        Field::Name => "form-name",
        Field::Description => "form-description",
        Field::Username => "form-username",
        Field::Password => "form-password",
        Field::PasswordAgain => "form-password-again",
        Field::CurrentPassword => "form-current-password",
        Field::Address => "form-address",
        Field::CaCertificate => "form-ca-certificate",
        Field::ClientCertificate => "form-client-certificate",
        Field::ClientKey => "form-client-key",
        Field::SignIn(field) => match field {
            SignInField::Code => "form-code",
            SignInField::Issuer => "form-issuer",
            SignInField::ClientId => "form-client-id",
            SignInField::ClientSecret => "form-client-secret",
            SignInField::DisplayName => "form-display-name",
            SignInField::Scopes => "form-scopes",
            SignInField::RoleClaim => "form-role-claim",
            SignInField::AdminValues => "form-admin-values",
            SignInField::OperatorValues => "form-operator-values",
        },
        Field::Port => "form-port",
        Field::DevicePath => "form-device-path",
        Field::Sender => "form-from",
        Field::Recipients => "form-to",
        Field::Topic => "form-topic",
        Field::Token => "form-token",
        other => record_dialog::field_id(other),
    };
    id.into()
}

impl DesktopShell {
    pub(crate) fn open_form(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        let fields = form.fields();
        self.forms_opened += 1;
        let open = OpenForm::new(self.forms_opened, form);
        self.open_dialog(Dialog::Form(Box::new(open)), window, cx);
        let mut inputs = FormInputs::default();
        for &spec in &fields {
            inputs.add(spec, cx);
        }
        let first = fields.first().and_then(|spec| inputs.get(spec.field));
        if let Some(first) = first.cloned() {
            first.update(cx, |input, cx| input.focus(window, cx));
        } else {
            let submit = cx.focus_handle();
            window.focus(&submit, cx);
            inputs.submit = Some(submit);
        }
        self.form_inputs = Some(inputs);
    }

    /// Fills in a field without a person.
    pub(crate) fn prefill(&self, field: Field, text: &str, cx: &mut Context<Self>) {
        let inputs = self.form_inputs.as_ref();
        if let Some(input) = inputs.and_then(|inputs| inputs.get(field)) {
            input.update(cx, |input, cx| input.set_text(text, cx));
        }
    }

    pub(crate) fn edit_channel(
        &mut self,
        channel: &ChannelRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = ChannelForm::edit(channel);
        let texts = form.saved_texts();
        self.open_form(Form::Channel(Box::new(form)), window, cx);
        for (field, text) in texts {
            self.prefill(field, &text, cx);
        }
    }

    pub(crate) fn add_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_form(Form::AddDevice(AddDevice::default()), window, cx);
        // The address that this app uses may only work on this computer.
        let hub_url = self.state.settings.hub_url.clone();
        if device_address(&hub_url).is_ok() {
            self.prefill(Field::Address, &hub_url, cx);
        }
    }

    pub(crate) fn edit_group(
        &mut self,
        group: &GroupItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = GroupForm {
            saved: Some(Box::new(group.clone())),
            members: group.member_ids.clone(),
        };
        self.open_form(Form::Group(form), window, cx);
        self.prefill(Field::Name, &group.name, cx);
        self.prefill(Field::Description, &group.description, cx);
    }

    /// Somebody else saved the group in the meantime. What this person did not touch follows, and
    /// what they typed stays, so saving again changes only that.
    pub(crate) fn catch_up_group(&mut self, cx: &mut Context<Self>) {
        let Some(OpenForm {
            form: Form::Group(form),
            ..
        }) = self.state.form_mut()
        else {
            return;
        };
        let Some(before) = form.saved.clone() else {
            return;
        };
        let mut groups = self.state.infra.groups.iter();
        let Some(now) = groups.find(|group| group.id == before.id).cloned() else {
            return;
        };
        for (field, old, new) in [
            (Field::Name, &before.name, &now.name),
            (Field::Description, &before.description, &now.description),
        ] {
            let inputs = self.form_inputs.as_ref();
            let input = inputs.and_then(|inputs| inputs.get(field));
            if input.is_some_and(|input| input.read(cx).text().trim() == old) {
                self.prefill(field, new, cx);
            }
        }
        if let Some(open) = self.state.form_mut()
            && let Form::Group(form) = &mut open.form
        {
            form.catch_up(now);
        }
    }

    /// A choice in the open form.
    pub(crate) fn change_form(&mut self, change: impl FnOnce(&mut Form), cx: &mut Context<Self>) {
        let Some(open) = self.state.form_mut().filter(|open| !open.sending) else {
            return;
        };
        change(&mut open.form);
        open.error = None;
        self.show_new_fields(cx);
        cx.notify();
    }

    /// The main button of the form, or Enter in one of its fields.
    pub(crate) fn submit_form(&mut self, cx: &mut Context<Self>) {
        if self.submit_incident(cx) {
            return;
        }
        match self.state.dialog {
            Some(Dialog::File(_)) => return self.send_file_change(cx),
            Some(Dialog::Docker(_)) => return self.submit_docker_form(cx),
            _ => {}
        }
        self.send_form(|request| request, cx);
    }

    /// Asks a Docker host or a sign-in provider whether it answers, or sends a test message,
    /// without saving anything.
    pub(crate) fn test_form(&mut self, cx: &mut Context<Self>) {
        let test = |request| match request {
            FormRequest::AddDockerHost(host) => FormRequest::TestDockerHost(host),
            FormRequest::SignIn(request) => FormRequest::SignIn(as_test(request)),
            FormRequest::SaveChannel { id, draft } => FormRequest::TestChannel { id, draft },
            other => other,
        };
        self.send_form(test, cx);
    }

    pub(crate) fn send_form(
        &mut self,
        make: impl FnOnce(FormRequest) -> FormRequest,
        cx: &mut Context<Self>,
    ) {
        let typed = self.typed_texts(cx);
        let Some(open) = self.state.form_mut().filter(|open| !open.sending) else {
            return;
        };
        if open.form.submit_label().is_none() {
            return;
        }
        open.error = None;
        match &mut open.form {
            Form::DockerHost(form) => form.test = None,
            Form::Channel(form) => form.test = None,
            _ => {}
        }
        if let Form::Record(form) = &mut open.form {
            form.forget_test();
        }
        if let Form::SignIn(SignInForm::SingleSignOn(form)) = &mut open.form {
            form.test = None;
        }
        let request = typed.and_then(|typed| {
            let text = |field| typed.get(&field).cloned().unwrap_or_default();
            if let Form::AddDevice(form) = &mut open.form {
                form.hub_url = device_address(&text(Field::Address))?;
            }
            open.form.request(text, Clock::system().now_unix())
        });
        match (request.map(make), &self.session) {
            (Err(error), _) => open.fail(error),
            (Ok(_), None) => open.fail(FormError::of_form("Not connected to a Hub.")),
            (Ok(request), Some(session)) => {
                open.sending = true;
                self.sent_form = Some((open.id, request.done_message()));
                let is_account = matches!(open.form, Form::Account(_));
                session.services.submit(open.id, request);
                // Nobody needs these passwords twice, not even after a refusal.
                if is_account && let Some(inputs) = &self.form_inputs {
                    inputs.forget_secrets(cx);
                }
            }
        }
        cx.notify();
    }

    /// What was typed. For a certificate or a key, the content of the file at the typed path.
    pub(crate) fn typed_texts(
        &self,
        cx: &Context<Self>,
    ) -> Result<HashMap<Field, String>, FormError> {
        let Some(inputs) = &self.form_inputs else {
            return Ok(HashMap::new());
        };
        let read = |(field, input): &(Field, Entity<TextInput>)| {
            let text = input.read(cx).text().to_owned();
            let text = if field.is_pem() && !text.trim().is_empty() {
                let unreadable = if cfg!(target_family = "wasm") {
                    "Paste the text of a PEM file."
                } else {
                    "There is no readable PEM file at this path."
                };
                read_pem(&text).ok_or_else(|| FormError::at(*field, unreadable))?
            } else {
                text
            };
            Ok((*field, text))
        };
        inputs.fields.iter().map(read).collect()
    }
}

/// Takes PEM text, or the path of a file that holds it.
pub(crate) fn read_pem(typed: &str) -> Option<String> {
    pem_from_text(typed).or_else(|| {
        let content = std::fs::read_to_string(typed.trim()).ok()?;
        pem_from_text(&content)
    })
}
