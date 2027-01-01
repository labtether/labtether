//! Choosing a device, a group or an action in a form: the chosen names, and below them a list
//! with a search while it is open.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
    uniform_list,
};
use labtether_ui_kit::{
    Icon, TextStyles, clickable, field_label, icon, list_row, note, solid, theme,
};
use labtether_ui_state::forms::records::{Choice, Slot};
use labtether_ui_state::forms::{Field, Form};

use super::parts::on_click;
use super::record_forms::View;
use crate::DesktopShell;

/// Half a row shows that there are more.
const LIST_HEIGHT: f32 = 198.0;
const ROW_HEIGHT: f32 = 36.0;

impl View<'_, '_> {
    /// A choice from a list that can be long: the chosen name, and the list while it is open.
    pub fn list(&self, slot: Slot, label: &'static str, none: &'static str) -> Div {
        let id = match slot {
            Slot::Step(key) => format!("form-step-device-{key}"),
            Slot::Targets => "form-targets".to_owned(),
            Slot::Action => "form-action".to_owned(),
            Slot::Device => "form-device".to_owned(),
            Slot::OtherDevice => "form-other-device".to_owned(),
        };
        let chosen = self.form.chosen(slot);
        let names: Vec<&str> = chosen.iter().map(|&id| self.name_of(slot, id)).collect();
        let (names, color) = if names.is_empty() {
            (none.to_owned(), theme().text3)
        } else {
            (names.join(", "), theme().text)
        };
        let is_open = self.form.picking == Some(slot);
        let button = div()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id)
            .role(gpui::Role::Button)
            .aria_label(format!("{label}: {names}"))
            .aria_expanded(is_open)
            .tab_index(0)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .h(px(32.0))
            .px(px(11.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(solid(theme().field_line))
            .bg(solid(theme().sunk))
            .cursor_pointer()
            .focus_visible(labtether_ui_kit::focus_ring)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_body()
                    .text_color(solid(color))
                    .truncate()
                    .child(names),
            )
            .child(icon(Icon::Down, 16.0, solid(theme().text3)))
            .on_click(on_click(self.cx, move |shell, window, cx| {
                shell.toggle_form_list(slot, window, cx);
            }));
        field_label(label, button)
            .children(is_open.then(|| self.open_list(slot)))
            .children(self.problem_at(Field::Chosen(slot)))
    }

    fn name_of<'n>(&'n self, slot: Slot, id: &'n str) -> &'n str {
        let state = self.ui.state;
        match slot {
            _ if id.is_empty() => "Every device",
            Slot::Action => {
                let mut actions = state.automation.actions.iter();
                let action = actions.find(|action| action.id == id);
                action.map_or("A deleted action", |action| &action.name)
            }
            _ => state.target_name(id),
        }
    }

    /// The search and the rows below it. Only the rows in view are built.
    fn open_list(&self, slot: Slot) -> Div {
        let choices = self.form.choices(self.ui.state, &self.typed(Field::Find));
        let choices: Rc<[Choice]> = choices.into();
        let count = choices.len();
        let inputs = self.ui.form_inputs;
        let find = inputs.and_then(|inputs| inputs.get(Field::Find));
        let build = move |shell: &mut DesktopShell,
                          range: Range<usize>,
                          _: &mut Window,
                          cx: &mut Context<DesktopShell>| {
            // A row alone is only as wide as its words.
            range
                .map(|at| {
                    let choice = choices.get(at);
                    let row = choice.and_then(|choice| choice_row(shell, slot, choice, cx));
                    div().w_full().children(row)
                })
                .collect::<Vec<_>>()
        };
        let rows = uniform_list("form-list", count, self.cx.processor(build))
            .h(px(LIST_HEIGHT.min(ROW_HEIGHT * count as f32)))
            .w_full();
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(solid(theme().field_line))
            .children(find.cloned())
            .map(|list| {
                if count == 0 {
                    list.child(note("Nothing found"))
                } else {
                    list.child(rows)
                }
            })
    }
}

/// A row with a tick box. Its whole width can be clicked, also in a virtual list, which does not
/// stretch its rows.
pub(super) fn tick_row(id: String, chosen: bool) -> Stateful<Div> {
    clickable(list_row(id), false)
        .w_full()
        .role(gpui::Role::CheckBox)
        .aria_toggled(chosen.into())
        .child(tick(chosen))
}

fn tick(chosen: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(16.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(solid(theme().text3))
        .when(chosen, |mark| {
            mark.border_color(solid(theme().text))
                .bg(solid(theme().text))
                .child(icon(Icon::Check, 12.0, solid(theme().popover)))
        })
}

fn choice_row(
    shell: &DesktopShell,
    slot: Slot,
    choice: &Choice,
    cx: &Context<DesktopShell>,
) -> Option<AnyElement> {
    let Some(labtether_ui_state::Dialog::Form(open)) = &shell.state().dialog else {
        return None;
    };
    let Form::Record(form) = &open.form else {
        return None;
    };
    let chosen = form.chosen(slot).contains(&choice.id.as_str());
    let row_id = match choice.id.as_str() {
        "" => "choice-every".to_owned(),
        id => format!("choice-{id}"),
    };
    let row = if slot.takes_many() {
        tick_row(row_id, chosen)
    } else {
        clickable(list_row(row_id), chosen)
    };
    let id = choice.id.clone();
    Some(
        row.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_body()
                .truncate()
                .child(choice.name.clone()),
        )
        .children(
            (!choice.detail.is_empty()).then(|| div().flex_none().text_meta().child(choice.detail)),
        )
        .when(chosen && !slot.takes_many(), |row| {
            row.child(icon(Icon::Check, 16.0, solid(theme().text2)))
        })
        .on_click(on_click(cx, move |shell, window, cx| {
            shell.pick_in_form(&id, window, cx);
        }))
        .into_any_element(),
    )
}
