//! The buttons and menu items that open the forms of [`super::record_forms`].

use gpui::{Context, Div, SharedString, Stateful, StatefulInteractiveElement};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::primary_button;
use labtether_ui_state::forms::records::RecordKind;

use super::parts::{ActionMenu, on_click};
use super::{PageView, Ui};
use crate::DesktopShell;

/// Makes `button` open the form for a new record.
pub(super) fn opens_new(
    button: Stateful<Div>,
    form: impl Fn() -> RecordKind + 'static,
    cx: &Context<DesktopShell>,
) -> Stateful<Div> {
    button.on_click(on_click(cx, move |shell, window, cx| {
        shell.open_record(form(), window, cx);
    }))
}

/// The page with its "New ..." button, for a person who may use it and once the list is here.
pub(super) fn with_new_button(
    page: PageView,
    ui: &Ui,
    kind: Kind,
    label: &'static str,
    form: fn() -> RecordKind,
    cx: &Context<DesktopShell>,
) -> PageView {
    if !ui.state.may_save(kind) || !ui.state.has_loaded(ui.state.active_page) {
        return page;
    }
    let id = SharedString::from(label.to_lowercase().replace(' ', "-"));
    page.action(opens_new(primary_button(id, label), form, cx))
}

/// "Edit", for a person who may save a record of this kind.
pub(super) fn edit_item<'a>(menu: ActionMenu<'a>, ui: &Ui, kind: Kind, id: &str) -> ActionMenu<'a> {
    let id = id.to_owned();
    menu.when(ui.state.may_save(kind), |menu| {
        menu.item("Edit", move |shell, window, cx| {
            shell.edit_record(kind, &id, window, cx);
        })
    })
}
