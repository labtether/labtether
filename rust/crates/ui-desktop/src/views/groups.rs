//! Groups view: host groups list, maintenance badges, and member/profile detail panel.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, action_button, metric_cell, status_badge, to_gpui_rgb};
use labtether_ui_state::{GroupItem, InfraState, InfraUiEvent};

use crate::views::format_unix_timestamp;

pub(crate) fn render<V: 'static>(
    state: &InfraState,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;

    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child("Groups"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(12.0))
                .child(metric_cell("Groups", state.groups.len().to_string()))
                .child(metric_cell(
                    "Maintenance",
                    state.maintenance_group_count().to_string(),
                ))
                .child(metric_cell(
                    "Affected Hosts",
                    state.maintenance_member_count().to_string(),
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .gap(px(16.0))
                .child(render_groups_list(state, cx, on_event))
                .child(render_detail(state.selected_group(), cx, on_event)),
        )
}

fn render_groups_list<V: 'static>(
    state: &InfraState,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let selected_id = state.selected_group_id.as_deref();
    let mut column = div().flex().flex_col().flex_1().gap(px(8.0));

    if state.groups.is_empty() {
        return column.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No groups"),
        );
    }

    column = column.children(state.groups.iter().enumerate().map(|(idx, group)| {
        let is_selected = selected_id == Some(group.id.as_str());
        let (bg, border, hover_bg) = if is_selected {
            (
                palette.surface_selected,
                palette.accent,
                palette.surface_selected,
            )
        } else {
            (palette.panel, palette.border, palette.surface_hover)
        };
        let click_id = group.id.clone();
        let selector_id = group.id.clone();
        let row_id = SharedString::from(format!("group-row-{idx}-{}", group.id));
        let count = group.member_ids.len();
        let member_word = if count == 1 { "member" } else { "members" };
        let meta = format!("{} | {count} {member_word}", group.profile);
        let (badge_label, badge_color) = if group.maintenance {
            ("Maintenance", palette.status_warn)
        } else {
            ("Active", palette.status_online)
        };

        div()
            .id(row_id)
            .role(Role::Button)
            .debug_selector(move || format!("group-row-{selector_id}"))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p(px(12.0))
            .gap(px(12.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(to_gpui_rgb(border))
            .bg(to_gpui_rgb(bg))
            .cursor_pointer()
            .hover(move |style| style.bg(to_gpui_rgb(hover_bg)))
            .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                on_event(view, InfraUiEvent::SelectGroup(Some(click_id.clone())), cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(to_gpui_rgb(palette.text_primary))
                            .child(SharedString::from(group.name.as_str())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(to_gpui_rgb(palette.text_secondary))
                            .child(meta),
                    ),
            )
            .child(status_badge(badge_label, badge_color))
    }));

    column
}

fn render_detail<V: 'static>(
    selected: Option<&GroupItem>,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let panel = div()
        .flex()
        .flex_col()
        .w(px(340.0))
        .p(px(16.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel));

    let Some(group) = selected else {
        return panel.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("Select a group"),
        );
    };

    let (badge_label, badge_color, toggle_label) = if group.maintenance {
        ("Maintenance", palette.status_warn, "End Maintenance")
    } else {
        ("Active", palette.status_online, "Start Maintenance")
    };
    let description = if group.description.trim().is_empty() {
        SharedString::from("None")
    } else {
        SharedString::from(group.description.as_str())
    };
    let toggle_id = group.id.clone();

    let members = if group.member_ids.is_empty() {
        div()
            .text_sm()
            .text_color(to_gpui_rgb(palette.text_secondary))
            .child("None")
    } else {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.0))
            .children(group.member_ids.iter().map(|member_id| {
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(to_gpui_rgb(palette.border))
                    .bg(to_gpui_rgb(palette.canvas))
                    .text_xs()
                    .text_color(to_gpui_rgb(palette.text_primary))
                    .child(SharedString::from(member_id.as_str()))
            }))
    };

    let mut detail = panel
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child(SharedString::from(group.name.as_str())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(status_badge(badge_label, badge_color))
                        .child(
                            action_button("group-clear-selection", "Clear")
                                .debug_selector(|| "group-clear-selection".to_owned())
                                .on_click(cx.listener(
                                    move |view, _event: &ClickEvent, _window, cx| {
                                        on_event(view, InfraUiEvent::SelectGroup(None), cx);
                                    },
                                )),
                        ),
                ),
        )
        .child(detail_field(
            "Group ID",
            SharedString::from(group.id.as_str()),
        ))
        .child(detail_field(
            "Profile",
            SharedString::from(group.profile.as_str()),
        ))
        .child(detail_field("Description", description));

    if group.maintenance {
        let until = group
            .maintenance_until_unix
            .map(format_unix_timestamp)
            .unwrap_or_else(|| "Until cleared".to_owned());
        detail = detail.child(detail_field("Maintenance Until", SharedString::from(until)));
    }

    detail
        .child(
            div().flex().flex_row().child(
                action_button("group-toggle-maintenance", toggle_label)
                    .debug_selector(|| "group-toggle-maintenance".to_owned())
                    .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                        on_event(
                            view,
                            InfraUiEvent::ToggleGroupMaintenance(toggle_id.clone()),
                            cx,
                        );
                    })),
            ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child("Members"),
                )
                .child(members),
        )
}

fn detail_field(label: &'static str, value: SharedString) -> Div {
    let palette = DARK_PALETTE;
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(label),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(value),
        )
}
