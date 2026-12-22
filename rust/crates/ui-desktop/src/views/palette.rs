//! Search: the field above every page, and the palette it opens.

use gpui::{
    ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement, Role, ScrollHandle,
    Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
    transparent_black,
};
use labtether_ui_kit::{
    Icon, TextStyles, clickable, focus_ring, icon, list_row, note, scrim, solid, theme,
};
use labtether_ui_state::{DesktopState, PaletteEntry, PaletteTarget, PaletteUiEvent};

use super::Ui;
use super::sidebar::page_icon;
use crate::DesktopShell;
use crate::keybindings::{PALETTE_CONTEXT, search_hint};

/// Looks like a field and opens the palette, where the typing happens.
pub(super) fn search_field(cx: &Context<DesktopShell>) -> Div {
    let theme = theme();
    div()
        .debug_selector(|| "header-bar".to_owned())
        .flex()
        .flex_none()
        .pt(px(20.0))
        .child(
            div()
                .id("open-command-palette")
                .debug_selector(|| "open-command-palette".to_owned())
                .role(Role::Button)
                .aria_label("Search")
                .tab_index(0)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .w(px(320.0))
                .h(px(32.0))
                .px(px(9.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(solid(theme.field_line))
                .bg(solid(theme.sunk))
                .cursor_pointer()
                .hover(move |style| style.bg(solid(theme.hover)))
                .focus_visible(focus_ring)
                .child(icon(Icon::Search, 16.0, solid(theme.text3)))
                .child(
                    div()
                        .flex_1()
                        .text_body()
                        .text_color(solid(theme.text3))
                        .child("Search"),
                )
                .child(div().text_micro().child(search_hint(cx)))
                .on_click(cx.listener(|shell, _: &ClickEvent, window, cx| {
                    shell.open_palette(window, cx);
                })),
        )
}

pub(super) fn render(
    ui: &Ui,
    scroll: &ScrollHandle,
    cx: &Context<DesktopShell>,
) -> Option<Stateful<Div>> {
    let palette = &ui.state.palette;
    if !palette.open {
        return None;
    }
    let theme = theme();
    let entries = &palette.entries;
    let mut rows = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if starts_category(entries, index, &palette.query) {
            rows.push(
                div()
                    .px(px(12.0))
                    .pt(px(8.0))
                    .pb(px(4.0))
                    .text_micro()
                    .child(entry.category)
                    .into_any_element(),
            );
        }
        rows.push(row(entry, index == palette.selected_index, cx).into_any_element());
    }
    if rows.is_empty() {
        rows.push(note("No matches").into_any_element());
    }
    let panel = div()
        .key_context(PALETTE_CONTEXT)
        .debug_selector(|| "palette".to_owned())
        .flex()
        .flex_col()
        .w(px(560.0))
        .max_w_full()
        .max_h(px(440.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(solid(theme.ring))
        .bg(solid(theme.popover))
        .occlude()
        .child(
            div()
                .flex_none()
                .p(px(12.0))
                .child(ui.inputs.palette.clone()),
        )
        .child(
            div()
                .id("palette-list")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .px(px(4.0))
                .pb(px(4.0))
                .border_t_1()
                .border_color(solid(theme.divider))
                .overflow_y_scroll()
                .track_scroll(scroll)
                .children(rows),
        );
    Some(
        scrim()
            .id("palette-scrim")
            .items_start()
            .pt(px(96.0))
            .on_click(cx.listener(|shell, _: &ClickEvent, window, cx| {
                shell.palette_event(PaletteUiEvent::Close, window, cx);
            }))
            .child(panel),
    )
}

fn row(entry: &PaletteEntry, chosen: bool, cx: &Context<DesktopShell>) -> Stateful<Div> {
    let target = entry.target.clone();
    let shape = match &entry.target {
        PaletteTarget::Page(page) => page_icon(*page),
        PaletteTarget::Device(_) => Icon::Devices,
    };
    clickable(
        list_row(format!("palette-item-{}", entry.id)).border_color(transparent_black()),
        chosen,
    )
    .child(icon(shape, 16.0, solid(theme().text3)))
    .child(
        div()
            .flex_1()
            .min_w(px(0.0))
            .text_name()
            .truncate()
            .child(entry.label.clone()),
    )
    .when(!entry.detail.is_empty(), |row| {
        row.child(div().flex_none().text_meta().child(entry.detail.clone()))
    })
    .on_click(cx.listener(move |shell, _: &ClickEvent, window, cx| {
        cx.stop_propagation();
        shell.palette_event(PaletteUiEvent::Select(target.clone()), window, cx);
    }))
}

/// Headings only fit the list before anything is typed. After that, the best match comes first
/// and the kinds are mixed.
fn starts_category(entries: &[PaletteEntry], index: usize, query: &str) -> bool {
    query.trim().is_empty()
        && (index == 0 || entries[index - 1].category != entries[index].category)
}

/// Where the chosen entry is among the rows and headings.
pub(crate) fn scroll_index(state: &DesktopState) -> usize {
    let palette = &state.palette;
    let up_to_chosen = palette.entries.len().min(palette.selected_index + 1);
    let headings = (0..up_to_chosen)
        .filter(|&index| starts_category(&palette.entries, index, &palette.query))
        .count();
    palette.selected_index + headings
}
