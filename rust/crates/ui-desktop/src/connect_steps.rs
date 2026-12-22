//! The second step of a sign-in in the connection form: a code, or the browser.

use gpui::Context;
use labtether_ui_state::{ConnectError, ConnectField, ConnectStep, HubFailure};

use crate::DesktopShell;
use crate::session::NextDialog;

impl DesktopShell {
    /// The password was right. The form asks for the code now.
    pub(crate) fn code_needed(&mut self, cx: &mut Context<Self>) {
        let form = &mut self.state.connect_form;
        form.connecting = false;
        form.error = None;
        form.step = ConnectStep::Code;
        self.inputs
            .code
            .update(cx, |input, cx| input.set_text("", cx));
        self.next_dialog = Some(NextDialog::NextField);
        cx.notify();
    }

    pub(crate) fn code_refused(&mut self, failure: &HubFailure, cx: &mut Context<Self>) {
        let Some(candidate) = &self.candidate else {
            return;
        };
        let message = failure.message(&candidate.config.hub_url);
        let error = ConnectError::new(ConnectField::Code, message);
        self.state.connect_form.fail(error);
        self.next_dialog = Some(NextDialog::NextField);
        cx.notify();
    }

    pub(crate) fn send_code(&mut self, cx: &mut Context<Self>) {
        let code = self.inputs.code.read(cx).text().trim().to_owned();
        let form = &mut self.state.connect_form;
        if code.is_empty() {
            form.fail(ConnectError::new(ConnectField::Code, "Enter a code."));
        } else if let Some(candidate) = &self.candidate {
            form.error = None;
            form.connecting = true;
            candidate.session.services.send_code(code);
        }
        cx.notify();
    }

    /// Opens the provider's page in the system's browser.
    pub(crate) fn sign_in_on(&mut self, page: String, cx: &mut Context<Self>) {
        cx.open_url(&page);
        self.state.connect_form.step = ConnectStep::Browser { page };
        cx.notify();
    }

    /// Gives up this sign-in. The address and the name stay in the form.
    pub(crate) fn back_to_details(&mut self, cx: &mut Context<Self>) {
        self.candidate = None;
        let form = &mut self.state.connect_form;
        form.step = ConnectStep::Details;
        form.connecting = false;
        form.error = None;
        self.inputs
            .code
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }
}
