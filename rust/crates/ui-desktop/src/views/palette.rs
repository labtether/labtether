//! Search: the field above every page, and the palette it opens.

use std::ops::Range;

use gpui::{
    AnyElement, ClickEvent, Context, Div, InteractiveElement, IntoElement, ListSizingBehavior,
    ParentElement, Role, Stateful, StatefulInteractiveElement, Styled, UniformListScrollHandle,
    div, prelude::FluentBuilder, px, transparent_black, uniform_list,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, clickable, focus_ring, icon, list_row, note, scrim, solid, theme,
};
use labtether_ui_state::{DesktopState, DeviceStatus, PaletteEntry, PaletteTarget, PaletteUiEvent};

use super::Ui;
use super::device_rows::{device_icon, problem_words};
use super::parts::device_tone;
use super::sidebar::page_icon;
use crate::DesktopShell;
use crate::keybindings::{PALETTE_CONTEXT, search_hint};

const ROW_HEIGHT: f32 = 36.0;

/// Looks like a field and opens the palette, where the typing happens.
pub(super) fn search_field(cx: &Context<DesktopShell>) -> Div {
    let theme = theme();
    div()
        .debug_selector(|| "header-bar".to_owned())
        .flex()
        .flex_none()
        .flex_row()
        .justify_between()
        .pt(px(24.0))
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
    scroll: &UniformListScrollHandle,
    cx: &Context<DesktopShell>,
) -> Option<Stateful<Div>> {
    let palette = &ui.state.palette;
    if !palette.open {
        return None;
    }
    let theme = theme();
    let entries = &palette.entries;
    let layout = PaletteLayout::new(entries, &palette.query);
    let list_body: AnyElement = if entries.is_empty() {
        div()
            .id("palette-list")
            .px(px(4.0))
            .pb(px(4.0))
            .border_t_1()
            .border_color(solid(theme.divider))
            .child(note("No matches"))
            .into_any_element()
    } else {
        let mut list = uniform_list(
            "palette-list",
            layout.total_rows,
            cx.processor(move |shell, range: Range<usize>, _, cx| {
                let pal = &shell.state.palette;
                let layout = PaletteLayout::new(&pal.entries, &pal.query);
                range
                    .map(|idx| match layout.row_at(&pal.entries, idx) {
                        Some(PaletteRow::Heading(title)) => div()
                            .h(px(ROW_HEIGHT))
                            .flex()
                            .items_end()
                            .px(px(12.0))
                            .pb(px(4.0))
                            .text_micro()
                            .child(title)
                            .into_any_element(),
                        Some(PaletteRow::Entry(entry_idx, entry)) => {
                            row(&shell.state, entry, entry_idx == pal.selected_index, cx)
                                .into_any_element()
                        }
                        None => div().h(px(ROW_HEIGHT)).into_any_element(),
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .track_scroll(scroll)
        .w_full()
        .flex_1()
        .min_h(px(0.0));
        list.style().restrict_scroll_to_axis = Some(true);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .px(px(4.0))
            .pb(px(4.0))
            .border_t_1()
            .border_color(solid(theme.divider))
            .child(list)
            .into_any_element()
    };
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
        .child(list_body);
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

fn row(
    state: &DesktopState,
    entry: &PaletteEntry,
    chosen: bool,
    cx: &Context<DesktopShell>,
) -> Stateful<Div> {
    let target = entry.target.clone();
    let (shape, tone) = match &entry.target {
        PaletteTarget::Page(page) => (page_icon(*page), Tone::Neutral),
        PaletteTarget::Device(id) => {
            state
                .node(id)
                .map_or((Icon::Devices, Tone::Neutral), |node| {
                    (
                        device_icon(node),
                        device_tone(DeviceStatus::parse(&node.status)),
                    )
                })
        }
    };
    clickable(
        list_row(format!("palette-item-{}", entry.id))
            .w_full()
            .h(px(ROW_HEIGHT))
            .border_color(transparent_black()),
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
        row.child(
            div()
                .flex_none()
                .text_meta()
                .child(problem_words(tone).child(entry.detail.clone())),
        )
    })
    .on_click(cx.listener(move |shell, _: &ClickEvent, window, cx| {
        cx.stop_propagation();
        shell.palette_event(PaletteUiEvent::Select(target.clone()), window, cx);
    }))
}

#[derive(Clone, Copy)]
struct PaletteLayout {
    show_headings: bool,
    /// Number of entries in the first category when headings are shown.
    first_group_len: usize,
    total_rows: usize,
}

enum PaletteRow<'a> {
    Heading(&'static str),
    Entry(usize, &'a PaletteEntry),
}

impl PaletteLayout {
    fn new(entries: &[PaletteEntry], query: &str) -> Self {
        let show_headings = query.trim().is_empty() && !entries.is_empty();
        if !show_headings {
            return Self {
                show_headings: false,
                first_group_len: entries.len(),
                total_rows: entries.len(),
            };
        }
        let first_cat = entries[0].category;
        let first_group_len = entries
            .iter()
            .take_while(|entry| entry.category == first_cat)
            .count();
        let headings = if first_group_len < entries.len() {
            2
        } else {
            1
        };
        Self {
            show_headings: true,
            first_group_len,
            total_rows: entries.len() + headings,
        }
    }

    fn row_at<'a>(&self, entries: &'a [PaletteEntry], row_idx: usize) -> Option<PaletteRow<'a>> {
        if !self.show_headings {
            return Some(PaletteRow::Entry(row_idx, entries.get(row_idx)?));
        }
        if row_idx == 0 {
            return Some(PaletteRow::Heading(entries.first()?.category));
        }
        if row_idx <= self.first_group_len {
            let entry_idx = row_idx - 1;
            return Some(PaletteRow::Entry(entry_idx, entries.get(entry_idx)?));
        }
        let second_heading_row = self.first_group_len + 1;
        if row_idx == second_heading_row {
            return Some(PaletteRow::Heading(
                entries.get(self.first_group_len)?.category,
            ));
        }
        let entry_idx = row_idx - 2;
        Some(PaletteRow::Entry(entry_idx, entries.get(entry_idx)?))
    }
}

/// Where the chosen entry is among the rows and headings.
pub(crate) fn scroll_index(state: &DesktopState) -> usize {
    let palette = &state.palette;
    let layout = PaletteLayout::new(&palette.entries, &palette.query);
    if !layout.show_headings {
        return palette.selected_index;
    }
    let headings = if palette.selected_index >= layout.first_group_len {
        2
    } else {
        1
    };
    palette.selected_index + headings
}
