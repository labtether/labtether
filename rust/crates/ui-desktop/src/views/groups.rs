//! Groups of devices.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, uniform_list,
};
use labtether_ui_kit::{
    ButtonKind, TextStyles, Tone, clickable, detail_panel, empty_state, list_row, note,
    primary_button, secondary_button, small, solid, tall_row, theme, two_lines,
};
use labtether_ui_state::forms::{Form, GroupForm, SILENCE_HOURS, SilenceSubject};
use labtether_ui_state::{DeviceStatus, GroupItem, GroupWindowKind, HubAction, Target};

use super::parts::{
    ActionMenu, DOT, close_panel, device_state, device_tone, form_button, hub_button, list_sheet,
    on_click, row_dot, row_end, state_word,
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
    let has_problem = |id: &String| {
        let node = ui.state.node(id);
        node.is_some_and(|node| DeviceStatus::parse(&node.status).is_problem())
    };
    // Room for a dot in every row, so that the names line up, or in none.
    let dots = group.member_ids.iter().any(has_problem);
    let member_list: AnyElement = if group.member_ids.is_empty() {
        note("No devices in this group")
            .px(px(0.0))
            .into_any_element()
    } else if group.member_ids.len() <= MEMBERS_VIRTUALIZE_AT {
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(group.member_ids.iter().map(|id| member(ui, id, dots, cx)))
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
                        let row = members.get(idx).map(|id| member(&ui, id, dots, cx));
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

fn member(ui: &Ui, id: &str, dots: bool, cx: &Context<DesktopShell>) -> AnyElement {
    let name = SharedString::from(ui.state.device_name(id).to_owned());
    let label = div()
        .flex_1()
        .min_w(px(0.0))
        .text_name()
        .truncate()
        .child(name);
    let Some(node) = ui.state.node(id) else {
        return div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .py(px(8.0))
            .when(dots, |row| row.child(row_dot(Tone::Neutral)))
            .child(label)
            .into_any_element();
    };
    let status = DeviceStatus::parse(&node.status);
    let tone = device_tone(status);
    let opened = id.to_owned();
    clickable(list_row(format!("group-member-{id}")), false)
        .mx(px(-12.0))
        .when(dots, |row| row.child(row_dot(tone)))
        .child(label)
        .when(status.is_problem(), |row| {
            row.child(state_word(tone, device_state(ui.clock, node)))
        })
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.open_device(&opened, cx)
        }))
        .into_any_element()
}
