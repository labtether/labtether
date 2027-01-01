//! Groups of devices.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, uniform_list,
};
use labtether_ui_kit::{
    ButtonKind, Icon, TextStyles, Tone, clickable, detail_panel, empty_state, icon_tile, note,
    primary_button, secondary_button, small, solid, tall_row, theme, two_lines,
};
use labtether_ui_state::forms::{Form, GroupForm, SILENCE_HOURS, SilenceSubject};
use labtether_ui_state::{GroupItem, GroupWindowKind, HubAction, Target};

use super::device_rows::{Columns, device_row};
use super::parts::{
    ActionMenu, DOT, close_panel, form_button, hub_button, list_sheet, on_click, row_end,
};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let infra = &ui.state.infra;
    let rows = infra
        .groups
        .iter()
        .map(|group| row(ui, group, cx).into_any_element())
        .collect();
    let page = PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No groups yet", ""),
        cx,
    ));
    let page = if may_change(ui) && ui.state.has_loaded(ui.state.active_page) {
        page.action(form_button(
            primary_button("new-group", "New group"),
            || Form::Group(GroupForm::default()),
            cx,
        ))
    } else {
        page
    };
    page.panel(
        infra.selected_group_id.clone().unwrap_or_default(),
        infra.selected_group().map(|group| details(ui, group, cx)),
    )
}

fn may_change(ui: &Ui) -> bool {
    ui.state.can("groups:write")
}

/// "Alerts silenced until 21:00" and "Maintenance until 21:00", while a window is open.
/// Maintenance silences alerts, too.
fn window_words(ui: &Ui, group: &GroupItem) -> Option<String> {
    let until = |kind| {
        let window = group.open_window(kind, ui.clock.now_unix())?;
        Some(ui.clock.short(window.end_unix))
    };
    if let Some(until) = until(GroupWindowKind::Maintenance) {
        return Some(format!("Maintenance until {until}"));
    }
    until(GroupWindowKind::Silence).map(|until| format!("Alerts silenced until {until}"))
}

/// Ends the open window of this kind, or opens one for some hours.
fn window_change(ui: &Ui, group: &GroupItem, kind: GroupWindowKind) -> Result<HubAction, Form> {
    let target = Target::new(&*group.id, &*group.name);
    match group.open_window(kind, ui.clock.now_unix()) {
        Some(window) => Ok(HubAction::EndGroupWindow {
            group: target,
            window_id: window.id.clone(),
            kind,
        }),
        None => Err(Form::Silence {
            subject: SilenceSubject::Group(target, kind),
            hours: SILENCE_HOURS[0],
        }),
    }
}

fn row(ui: &Ui, group: &GroupItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let id = group.id.clone();
    let selected = ui.state.infra.selected_group_id.as_deref() == Some(id.as_str());
    let members = match group.member_ids.len() {
        0 => "No devices".to_owned(),
        1 => "1 device".to_owned(),
        count => format!("{count} devices"),
    };
    let detail = if group.description.is_empty() {
        members
    } else {
        format!("{members}{DOT}{}", group.description)
    };
    clickable(tall_row(format!("group-row-{id}")), selected)
        .aria_label(format!("{}, {detail}", group.name))
        .child(two_lines(SharedString::from(group.name.clone()), detail))
        .children(window_words(ui, group).map(row_end))
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.state.infra.selected_group_id = Some(id.clone());
            cx.notify();
        }))
}

const MEMBERS_VIRTUALIZE_AT: usize = 20;

fn details(ui: &Ui, group: &GroupItem, cx: &Context<DesktopShell>) -> Div {
    let open = window_words(ui, group);
    let member_list: AnyElement = if group.member_ids.is_empty() {
        note("No devices in this group")
            .px(px(0.0))
            .into_any_element()
    } else if group.member_ids.len() <= MEMBERS_VIRTUALIZE_AT {
        div()
            .flex()
            .flex_col()
            .children(group.member_ids.iter().map(|id| member(ui, id, cx)))
            .into_any_element()
    } else {
        let count = group.member_ids.len();
        let clock = ui.clock.clone();
        let mut list = uniform_list(
            "group-members",
            count,
            cx.processor(move |shell, range: Range<usize>, _, cx| {
                let ui = shell.ui(&clock);
                let members = ui
                    .state
                    .infra
                    .selected_group()
                    .map(|g| g.member_ids.as_slice())
                    .unwrap_or_default();
                range
                    .map(|idx| {
                        let row = members.get(idx).map(|id| member(&ui, id, cx));
                        div().w_full().children(row)
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .w_full()
        .h(px(420.0));
        list.style().restrict_scroll_to_axis = Some(true);
        list.into_any_element()
    };
    detail_panel(group.name.clone(), close_panel(cx))
        .debug_selector(|| "group-detail".to_owned())
        .when(!group.description.is_empty(), |panel| {
            panel.child(
                div()
                    .text_body()
                    .text_color(solid(theme().text2))
                    .child(group.description.clone()),
            )
        })
        .children(open.map(|words| div().text_meta().child(words)))
        .children(may_change(ui).then(|| controls(ui, group, cx)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_micro().child("Devices"))
                .child(member_list),
        )
}

fn controls(ui: &Ui, group: &GroupItem, cx: &Context<DesktopShell>) -> Div {
    let silence = match window_change(ui, group, GroupWindowKind::Silence) {
        Ok(action) => hub_button(ui, "group-silence", action, ButtonKind::Secondary, cx),
        Err(form) => Some(form_button(
            small(secondary_button("group-silence", "Silence alerts")),
            move || form.clone(),
            cx,
        )),
    };
    let menu = ActionMenu::new(ui, "group-menu", &group.name, cx);
    let menu = match window_change(ui, group, GroupWindowKind::Maintenance) {
        Ok(action) => menu.hub(action),
        Err(form) => menu.item("Start maintenance", move |shell, window, cx| {
            shell.open_form(form.clone(), window, cx);
        }),
    };
    let menu = menu.hub(HubAction::DeleteGroup(Target::new(
        &*group.id,
        &*group.name,
    )));
    let edited = group.clone();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .children(silence)
        .child(
            small(secondary_button("group-edit", "Edit"))
                .on_click(on_click(cx, move |shell, window, cx| {
                    shell.edit_group(&edited, window, cx)
                })),
        )
        .child(div().flex_1())
        .children(menu.build())
}

/// A device looks here as it does on the Devices page.
fn member(ui: &Ui, id: &str, cx: &Context<DesktopShell>) -> AnyElement {
    if let Some(node) = ui.state.node(id) {
        return device_row(ui, "group-member", node, None, Columns::None, false, cx)
            .mx(px(-12.0))
            .into_any_element();
    }
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .h(px(48.0))
        .child(icon_tile(Icon::Devices, 32.0, Tone::Neutral))
        .child(two_lines(id.to_owned(), "Not on the Hub"))
        .into_any_element()
}
