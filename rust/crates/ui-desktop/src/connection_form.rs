//! The form for a connection to another server: trying it, and accepting the certificate that
//! the server shows.

use gpui::Context;
use labtether_client_core::record_edits::RecordDraft;
use labtether_ui_state::forms::records::{ConnectionForm, RecordKind};
use labtether_ui_state::forms::{Field, Form, FormAnswer, FormRequest};
use labtether_ui_state::{ConnectionTest, ToastLevel};

use crate::DesktopShell;

impl DesktopShell {
    fn connection_form(&mut self) -> Option<&mut ConnectionForm> {
        let Form::Record(form) = &mut self.state.form_mut()?.form else {
            return None;
        };
        match &mut form.kind {
            RecordKind::Connection(form) => Some(form),
            _ => None,
        }
    }

    /// Asks the server or console whether it answers, without saving anything.
    pub(crate) fn test_connection(&mut self, cx: &mut Context<Self>) {
        let test = |request| match request {
            FormRequest::SaveRecord {
                id,
                draft: RecordDraft::Connection(draft),
                ..
            } => FormRequest::TestConnection { id, draft },
            FormRequest::SaveRecord {
                id,
                draft: RecordDraft::Console(draft),
                ..
            } => FormRequest::TestConsole { id, draft },
            other => other,
        };
        self.send_form(test, cx);
    }

    /// Puts the fingerprint that the server showed into the form.
    pub(crate) fn trust_certificate(&mut self, cx: &mut Context<Self>) {
        let shown = self.connection_form().and_then(ConnectionForm::trust_shown);
        if let Some(fingerprint) = shown {
            self.change_form(|_| {}, cx);
            self.prefill(Field::Fingerprint, &fingerprint, cx);
        }
    }

    /// The answer to a test, or to saving a connection that the server refused, came after the
    /// form was closed.
    pub(crate) fn tested_without_form(
        &mut self,
        id: u64,
        answer: &FormAnswer,
        cx: &mut Context<Self>,
    ) -> bool {
        let FormAnswer::ConnectionTest(test) = answer else {
            return false;
        };
        let sent = self.sent_form.take_if(|(sent, _)| *sent == id);
        // Only a request to save has something to say when it is done.
        if sent.is_some_and(|(_, done)| !done.is_empty()) {
            let why = test.error.as_deref().unwrap_or_default();
            let message = format!("The connection was not saved. {why}");
            self.notify_person(ToastLevel::Error, message, cx);
        }
        true
    }
}

/// "pve01 answered. Proxmox VE 9.1.4, 2 nodes, 6 guests."
pub(crate) fn test_words(name: &str, test: &ConnectionTest) -> String {
    match test.found.as_deref() {
        Some(found) if !found.is_empty() => format!("{name} answered. {found}."),
        _ => format!("{name} answered."),
    }
}
