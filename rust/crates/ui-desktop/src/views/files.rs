//! Files view: path bar, Parent button, clickable entries, and selected file detail card.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{AccessState, AccessUiEvent, FileEntry, format_byte_size};

use crate::views::format_unix_timestamp;

pub(crate) fn render<V: 'static>(
    state: &AccessState,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let can_parent = state.files.can_go_parent();
    let mut parent_button = action_button("files-parent", "Parent")
        .debug_selector(|| "files-parent".to_owned())
        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
            on_event(view, AccessUiEvent::NavigateParentDir, cx);
        }));
    if !can_parent {
        parent_button = parent_button
            .bg(to_gpui_rgb(palette.panel))
            .text_color(to_gpui_rgb(palette.text_secondary));
    }

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child("Files"),
        )
        .child(parent_button);

    let path_bar = render_path_bar(state, cx, on_event);
    let entries_column = render_entries(state, cx, on_event);
    let detail_card = render_detail(state.files.selected_entry(), cx, on_event);

    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(header)
        .child(path_bar)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .gap(px(16.0))
                .child(entries_column)
                .child(detail_card),
        )
}

fn render_path_bar<V: 'static>(
    state: &AccessState,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let crumbs = state.files.breadcrumbs();
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .p(px(10.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .children(crumbs.into_iter().enumerate().map(|(idx, crumb)| {
            let click_path = crumb.path.clone();
            let selector_id = format!("files-breadcrumb-{idx}");
            let label_color = if crumb.path == state.files.current_path {
                palette.text_primary
            } else {
                palette.text_secondary
            };

            div()
                .id(SharedString::from(selector_id.clone()))
                .role(Role::Button)
                .debug_selector(move || selector_id.clone())
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(4.0))
                .bg(to_gpui_rgb(palette.canvas))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .text_sm()
                .text_color(to_gpui_rgb(label_color))
                .cursor_pointer()
                .hover(move |style| style.bg(to_gpui_rgb(palette.surface_hover)))
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(view, AccessUiEvent::NavigatePath(click_path.clone()), cx);
                }))
                .child(SharedString::from(crumb.label))
        }))
}

fn render_entries<V: 'static>(
    state: &AccessState,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let selected = state.files.selected_path.as_deref();
    if state.files.entries.is_empty() {
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .p(px(16.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(to_gpui_rgb(palette.border))
            .bg(to_gpui_rgb(palette.panel))
            .text_sm()
            .text_color(to_gpui_rgb(palette.text_secondary))
            .child("Empty directory");
    }

    div().flex().flex_col().flex_1().gap(px(8.0)).children(
        state.files.entries.iter().enumerate().map(|(idx, entry)| {
            let is_selected = selected == Some(entry.path.as_str());
            let (bg, border, hover_bg) = if is_selected {
                (
                    palette.surface_selected,
                    palette.accent,
                    palette.surface_selected,
                )
            } else {
                (palette.panel, palette.border, palette.surface_hover)
            };
            let click_path = entry.path.clone();
            let selector_path = entry.path.clone();
            let is_dir = entry.is_dir;
            let row_id = SharedString::from(format!("files-row-{idx}-{}", entry.name));
            let (kind_label, kind_color, size_label) = if is_dir {
                ("Dir", palette.accent, "--".to_owned())
            } else {
                (
                    "File",
                    palette.text_secondary,
                    format_byte_size(entry.size_bytes),
                )
            };

            div()
                .id(row_id)
                .role(Role::Button)
                .debug_selector(move || format!("files-entry-{selector_path}"))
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
                    let event = if is_dir {
                        AccessUiEvent::OpenDirectory(click_path.clone())
                    } else {
                        AccessUiEvent::SelectFile(click_path.clone())
                    };
                    on_event(view, event, cx);
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(status_badge(kind_label, kind_color))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(to_gpui_rgb(palette.text_primary))
                                .child(SharedString::from(entry.name.as_str())),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(size_label),
                )
        }),
    )
}

fn render_detail<V: 'static>(
    selected: Option<&FileEntry>,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let panel = div()
        .flex()
        .flex_col()
        .w(px(320.0))
        .p(px(16.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel));

    let Some(entry) = selected else {
        return panel.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("Select a file"),
        );
    };

    let size_text = if entry.is_dir {
        "Directory".to_owned()
    } else {
        format_byte_size(entry.size_bytes)
    };
    let action_path = entry.path.clone();
    let action = if entry.is_dir {
        action_button("files-open-dir", "Open")
            .debug_selector(|| "files-open-dir".to_owned())
            .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                on_event(view, AccessUiEvent::OpenDirectory(action_path.clone()), cx);
            }))
    } else {
        action_button("files-download", "Download")
            .debug_selector(|| "files-download".to_owned())
            .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                on_event(view, AccessUiEvent::DownloadFile(action_path.clone()), cx);
            }))
    };

    panel
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(SharedString::from(entry.name.as_str())),
        )
        .child(detail_field(
            "Path",
            SharedString::from(entry.path.as_str()),
        ))
        .child(detail_field("Size", SharedString::from(size_text)))
        .child(detail_field(
            "Modified",
            SharedString::from(format_unix_timestamp(entry.modified_unix)),
        ))
        .child(div().flex().flex_row().child(action))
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
