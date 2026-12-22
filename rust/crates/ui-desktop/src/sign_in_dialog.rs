//! Opens the forms for two-factor sign-in and single sign-on, and moves through their steps.

use gpui::{Context, Window};
use labtether_ui_state::forms::Form;
use labtether_ui_state::forms::sign_in::{SignInForm, SignInRequest, SsoForm};
use labtether_ui_state::{ConnectStep, Dialog};

use crate::DesktopShell;
use crate::session::NextDialog;

impl DesktopShell {
    pub(crate) fn change_single_sign_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = self.state.admin.single_sign_on.clone() else {
            return;
        };
        let form = SsoForm::new(saved);
        let texts = form.texts();
        let form = SignInForm::SingleSignOn(Box::new(form));
        self.open_form(Form::SignIn(form), window, cx);
        for (field, text) in texts {
            self.prefill(field, &text, cx);
        }
        self.focus_next_field(window, cx);
    }

    /// The Hub's answer took the form to its next step, which can have other fields.
    pub(crate) fn show_next_step(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.state.form_mut() else {
            return;
        };
        if !matches!(&open.form, Form::SignIn(form) if !matches!(form, SignInForm::SingleSignOn(_)))
        {
            return;
        }
        let fields = open.form.fields();
        let inputs = self.form_inputs.get_or_insert_default();
        for spec in fields {
            inputs.add(spec, cx);
        }
        self.next_dialog = Some(NextDialog::NextField);
    }

    /// Puts the keyboard where the next thing is typed.
    pub(crate) fn focus_next_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &self.state;
        let next = match &state.dialog {
            Some(Dialog::Form(open)) => {
                let fields = open.form.fields();
                let inputs = self.form_inputs.as_ref();
                fields
                    .first()
                    .and_then(|spec| inputs?.get(spec.field).cloned())
            }
            _ if state.connect_form.step == ConnectStep::Code => Some(self.inputs.code.clone()),
            _ => return,
        };
        match next {
            Some(input) => input.update(cx, |input, cx| input.focus(window, cx)),
            None => window.focus(&self.dialog_focus, cx),
        }
    }
}

/// The request that only tries the settings of a form.
pub(crate) fn as_test(request: SignInRequest) -> SignInRequest {
    match request {
        SignInRequest::SaveSso(settings) => SignInRequest::TestSso(settings),
        other => other,
    }
}
