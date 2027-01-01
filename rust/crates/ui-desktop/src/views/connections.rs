//! Connections to Proxmox VE, Portainer, TrueNAS, Unraid and Proxmox Backup Server: their list
//! in Settings, and the part of the form that only they have.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{
    Icon, TextStyles, Tone, empty_state, field_label, note, secondary_button, section,
    section_title, sheet, small, tall_row,
};
use labtether_ui_state::forms::records::{CertificateCheck, ConnectionForm, RecordKind};
use labtether_ui_state::forms::{Field, Form};
use labtether_ui_state::{ConnectionKind, ConnectionRecord, HubAction, Page, Target};

use super::Ui;
use super::forms::{column, meaning};
use super::parts::{ActionMenu, DOT, on_click, row_end, state_word};
use super::record_buttons::{edit_item, opens_new};
use super::record_forms::View;
use super::services::logo_tile;
use crate::DesktopShell;
use crate::connection_form::test_words;

/// Only an admin may see and change connections.
pub(super) fn list(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let state = ui.state;
    if !state.has_hub() || !state.may_save(Kind::Connection) || state.rights.is_none() {
        return None;
    }
    let connections = &state.admin.connections;
    let new = || RecordKind::Connection(ConnectionForm::default());
    let add = small(secondary_button("new-connection", "Add connection"));
    let title = section_title("Connections").child(opens_new(add, new, cx));
    let rows = connections.iter().map(|it| row(ui, it, cx));
    let sheet = if !connections.is_empty() {
        sheet().children(rows)
    } else if state.has_loaded(Page::Settings) {
        sheet().child(empty_state(
            "No connections yet",
            "Proxmox VE, Portainer, TrueNAS, Unraid and Proxmox Backup Server",
        ))
    } else {
        sheet().child(note("Loading"))
    };
    Some(section(title, sheet))
}

fn row(ui: &Ui, connection: &ConnectionRecord, cx: &Context<DesktopShell>) -> impl IntoElement {
    let id = &connection.id;
    let problem = (connection.reachable == Some(false)).then(|| {
        let error = connection.error.clone();
        error.unwrap_or_else(|| "No answer".to_owned())
    });
    let (tone, detail) = match problem {
        Some(problem) => (Tone::Bad, problem),
        None => {
            let kind = connection.kind.label();
            (Tone::Neutral, format!("{kind}{DOT}{}", connection.address))
        }
    };
    let found = match connection.reachable {
        Some(true) => connection.found.clone(),
        Some(false) => None,
        None => Some("Not checked yet".to_owned()),
    };
    let target = Target::new(&**id, &*connection.name);
    let menu = ActionMenu::new(ui, format!("connection-menu-{id}"), &connection.name, cx);
    let menu = edit_item(menu, ui, Kind::Connection, id)
        .hub(HubAction::TestConnection(target.clone()))
        .hub(HubAction::RemoveConnection(target))
        .build();
    let other = match connection.kind {
        ConnectionKind::Unraid => Icon::Storage,
        _ => Icon::Devices,
    };
    tall_row(format!("connection-row-{id}"))
        .py(px(4.0))
        .child(logo_tile([connection.kind.label()], other, 32.0, tone))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .child(div().text_name().truncate().child(connection.name.clone()))
                // All of a problem can be read, so its line wraps.
                .child(state_word(tone, detail).map(|words| match tone {
                    Tone::Bad => words.whitespace_normal(),
                    _ => words.text_meta().truncate(),
                })),
        )
        .children(found.map(row_end))
        .children(menu)
}

impl View<'_, '_> {
    pub(super) fn connection(&self, form: &ConnectionForm) -> Div {
        let kind = form.is_new().then(|| {
            self.options(
                "Server",
                "server",
                &ConnectionKind::ALL,
                form.kind,
                |it| match it {
                    // The full name has no room beside the others.
                    ConnectionKind::Pbs => "PBS".to_owned(),
                    it => it.label().to_owned(),
                },
                |kind, it| on_connection(kind, |form| form.kind = it),
            )
        });
        let check = self.options(
            "Certificate",
            "certificate",
            &CertificateCheck::ALL,
            form.check,
            |it| it.label().to_owned(),
            |kind, it| on_connection(kind, |form| form.check = it),
        );
        column()
            .children(kind)
            .child(self.text(Field::Name))
            .child(self.text(Field::Address))
            .when(form.kind.has_token_id(), |form| {
                form.child(self.text(Field::TokenId))
            })
            .child(self.text(Field::Secret).child(meaning(form.needs())))
            .child(check)
            .children(match form.check {
                CertificateCheck::Known => None,
                CertificateCheck::OwnCa => Some(self.text(Field::CaCertificate)),
                CertificateCheck::Fingerprint => Some(self.text(Field::Fingerprint)),
            })
    }
}

/// What came of a test. It stands below the scrolling part of the form, so it is always in sight.
pub(super) fn test_result(form: &Form, cx: &Context<DesktopShell>) -> Option<Div> {
    let Form::Record(form) = form else {
        return None;
    };
    let RecordKind::Connection(form) = &form.kind else {
        return None;
    };
    if let Some(test) = form.test.as_ref().filter(|test| test.ok) {
        let words = meaning(test_words("The server", test));
        return Some(words.debug_selector(|| "form-tested".to_owned()));
    }
    let shown = form.untrusted()?.to_owned();
    let trust = small(secondary_button(
        "trust-certificate",
        "Trust this certificate",
    ))
    .on_click(on_click(cx, |shell, _, cx| shell.trust_certificate(cx)));
    let block = div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(div().text_mono().child(shown))
        .child(meaning(
            "Compare it with the certificate on the server first.",
        ))
        .child(div().flex().child(trust));
    Some(field_label("SHA-256 fingerprint of the server", block))
}

fn on_connection(kind: &mut RecordKind, run: impl FnOnce(&mut ConnectionForm)) {
    if let RecordKind::Connection(form) = kind {
        form.test = None;
        run(form);
    }
}
