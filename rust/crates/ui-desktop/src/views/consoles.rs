//! Saved IPMI 2.0 Serial over LAN (SOL) BMCs and Agent local hardware serial consoles:
//! their list in Settings, and their record form.

use gpui::{Context, Div, InteractiveElement, IntoElement, ParentElement, Styled, div, px};
use labtether_client_core::consoles::{ConsoleKind, ConsoleRecord};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{
    empty_state, note, secondary_button, section, section_title, sheet, small, tall_row, two_lines,
};
use labtether_ui_state::forms::records::{
    BAUD_RATES, CIPHER_SUITES, ConsoleForm, RecordKind, Slot,
};
use labtether_ui_state::forms::{Field, Form};
use labtether_ui_state::{HubAction, Page, Target};

use super::Ui;
use super::forms::{column, meaning};
use super::parts::{ActionMenu, DOT};
use super::record_buttons::{edit_item, opens_new};
use super::record_forms::View;
use crate::DesktopShell;

/// Only an admin may manage saved consoles in Settings.
pub(super) fn list(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let state = ui.state;
    if !state.has_hub() || !state.may_save(Kind::Console) || state.rights.is_none() {
        return None;
    }
    let consoles = &state.admin.consoles;
    let new = || RecordKind::Console(ConsoleForm::default());
    let add = small(secondary_button("new-console", "Add console"));
    let title = section_title("Consoles").child(opens_new(add, new, cx));
    let rows = consoles.iter().map(|it| row(ui, it, cx));
    let sheet = if !consoles.is_empty() {
        sheet().children(rows)
    } else if state.has_loaded(Page::Settings) {
        sheet().child(empty_state(
            "No consoles yet",
            "IPMI 2.0 Serial over LAN BMCs and Agent hardware serial ports",
        ))
    } else {
        sheet().child(note("Loading"))
    };
    Some(section(title, sheet))
}

fn row(ui: &Ui, console: &ConsoleRecord, cx: &Context<DesktopShell>) -> impl IntoElement {
    let id = &console.id;
    let detail = console_summary(ui, console);
    let target = Target::new(id.as_str(), console.name.as_str());
    let open_target = target.clone();
    let menu = ActionMenu::new(ui, format!("console-menu-{id}"), &console.name, cx);
    let menu = menu
        .when(ui.state.can("terminal:write"), |menu| {
            menu.item("Open", move |shell, window, cx| {
                shell.open_console(open_target.clone(), window, cx);
            })
        })
        .hub(HubAction::TestConsole(target.clone()));
    let menu = edit_item(menu, ui, Kind::Console, id)
        .hub(HubAction::RemoveConsole(target))
        .build();
    tall_row(format!("console-row-{id}"))
        .py(px(6.0))
        .child(two_lines(console.name.clone(), detail))
        .child(div().flex_1())
        .children(menu)
}

pub(super) fn console_summary(ui: &Ui, console: &ConsoleRecord) -> String {
    match console.kind {
        ConsoleKind::IpmiSol => format!(
            "{}{DOT}{}:{} ({})",
            console.kind.label(),
            console.host,
            console.port,
            console.username
        ),
        ConsoleKind::Serial => {
            let device = console
                .asset_id
                .as_deref()
                .map(|id| ui.state.device_name(id))
                .unwrap_or("Unknown device");
            format!(
                "{}{DOT}{} @ {} baud ({device})",
                console.kind.label(),
                console.device_path,
                console.baud_rate
            )
        }
    }
}

impl View<'_, '_> {
    pub(super) fn console(&self, form: &ConsoleForm) -> Div {
        let kind = form.is_new().then(|| {
            self.options(
                "Type",
                "console-kind",
                &ConsoleKind::ALL,
                form.kind,
                |it| it.label().to_owned(),
                |kind, it| on_console(kind, |form| form.kind = it),
            )
        });
        match form.kind {
            ConsoleKind::IpmiSol => {
                let suite = self.options(
                    "Cipher suite",
                    "cipher-suite",
                    &CIPHER_SUITES,
                    CIPHER_SUITES
                        .into_iter()
                        .find(|(id, _)| *id == form.cipher_suite)
                        .unwrap_or(CIPHER_SUITES[0]),
                    |(_, label)| label.to_owned(),
                    |kind, (id, _)| on_console(kind, |form| form.cipher_suite = id),
                );
                column()
                    .children(kind)
                    .child(self.text(Field::Name))
                    .child(self.text(Field::Address))
                    .child(self.text(Field::Port))
                    .child(self.text(Field::Username))
                    .child(
                        self.text(Field::Password).child(meaning(
                            "Stored encrypted with the Hub key. RMCP+ uses Suite 17 (SHA-256) with fallback to Suite 3.",
                        )),
                    )
                    .child(suite)
                    .child(self.list(Slot::Device, "Linked device (optional)", "None"))
            }
            ConsoleKind::Serial => {
                let baud = self.options(
                    "Baud rate",
                    "baud-rate",
                    &BAUD_RATES,
                    form.baud_rate,
                    |rate| rate.to_string(),
                    |kind, rate| on_console(kind, |form| form.baud_rate = rate),
                );
                column()
                    .children(kind)
                    .child(self.text(Field::Name))
                    .child(self.list(Slot::Device, "Device", "Choose a device"))
                    .child(self.text(Field::DevicePath).child(meaning(
                        "Hardware serial port on the agent host, such as /dev/ttyUSB0, /dev/ttyS0, /dev/cu.*, or COM3.",
                    )))
                    .child(baud)
            }
        }
    }
}

/// Shows the BMC or serial test result below the scrolling fields.
pub(super) fn test_result(form: &Form) -> Option<Div> {
    let Form::Record(form) = form else {
        return None;
    };
    let RecordKind::Console(form) = &form.kind else {
        return None;
    };
    let test = form.test.as_ref().filter(|test| test.ok)?;
    let words = match test.found.as_deref() {
        Some(found) if !found.is_empty() => format!("Console answered. {found}."),
        _ => "Console answered.".to_owned(),
    };
    Some(meaning(words).debug_selector(|| "form-tested".to_owned()))
}

fn on_console(kind: &mut RecordKind, run: impl FnOnce(&mut ConsoleForm)) {
    if let RecordKind::Console(form) = kind {
        form.test = None;
        run(form);
    }
}
