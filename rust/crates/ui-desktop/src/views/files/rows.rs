//! The list of files: what its columns are called and sorted by, and a row for each file.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, transparent_black,
};
use labtether_client_core::files::{DeviceFile, DeviceFileKind};
use labtether_ui_kit::{Icon, TextStyles, clickable, focus_ring, icon, list_row, solid, theme};
use labtether_ui_state::files::{FileColumn, FilesState, kind_word, parent, size_words};

use super::super::Ui;
use super::super::parts::{on_click, one_line, row_end};
use super::may;
use super::one_file::file_menu;
use crate::DesktopShell;

const SIZE_WIDTH: f32 = 72.0;
const TIME_WIDTH: f32 = 96.0;
/// The menu at the end of a row.
const MENU_WIDTH: f32 = 28.0;

/// The name has the whole room, unless something stands beside it.
fn file_name(name: &str, detail: String) -> Div {
    let name = SharedString::from(name.to_owned());
    if detail.is_empty() {
        let name = div().text_name().truncate().child(name);
        div().flex_1().min_w(px(0.0)).child(name)
    } else {
        one_line(name, detail)
    }
}

/// The panel takes the room of the time, and shows it.
fn shows_time(files: &FilesState) -> bool {
    files.chosen_path().is_none()
}

pub(super) fn headings(files: &FilesState, cx: &Context<DesktopShell>) -> Div {
    let heading = |id: &'static str, label: &'static str, column: FileColumn| {
        let sort = files.sort();
        let order = (sort.by == column).then(|| {
            let way = if sort.descending {
                Icon::ArrowDown
            } else {
                Icon::Up
            };
            icon(way, 12.0, solid(theme().text3))
        });
        let order_words = match (sort.by == column, sort.descending) {
            (false, _) => "",
            (true, false) => ", ascending",
            (true, true) => ", descending",
        };
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .aria_label(format!("Sort by {label}{order_words}"))
            .tab_index(0)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(transparent_black())
            .cursor_pointer()
            .focus_visible(focus_ring)
            .hover(|style| style.text_color(solid(theme().text)))
            .child(label)
            .children(order)
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.state.access.files.sort_by(column);
                cx.notify();
            }))
    };
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .h(px(34.0))
        .mb(px(4.0))
        .px(px(12.0))
        .border_b_1()
        .border_color(solid(theme().divider))
        .text_micro()
        .child(
            div()
                .flex_1()
                .flex()
                .child(heading("files-sort-name", "Name", FileColumn::Name)),
        )
        .child(div().w(px(SIZE_WIDTH)).flex().justify_end().child(heading(
            "files-sort-size",
            "Size",
            FileColumn::Size,
        )))
        .when(shows_time(files), |row| {
            row.child(div().w(px(TIME_WIDTH)).flex().justify_end().child(heading(
                "files-sort-time",
                "Modified",
                FileColumn::Modified,
            )))
        })
        .child(div().w(px(MENU_WIDTH)))
}

fn file_icon(file: &DeviceFile) -> impl IntoElement {
    let kind = if file.kind.opens_as_folder() {
        Icon::Files
    } else {
        Icon::File
    };
    icon(kind, 16.0, solid(theme().text3))
}

pub(super) fn file_row(
    ui: &Ui,
    files: &FilesState,
    file: &DeviceFile,
    cx: &Context<DesktopShell>,
) -> Stateful<Div> {
    let path = files.path_of(file);
    let selected = files.chosen_path().is_some_and(|it| it == path);
    let detail = if file.path.is_empty() {
        kind_word(file.kind).unwrap_or_default().to_owned()
    } else {
        parent(&file.path).to_owned()
    };
    let opens = file.kind.opens_as_folder();
    let clicked = path.clone();
    clickable(list_row(format!("file-row-{path}")), selected)
        .aria_label(file.name.clone())
        .child(file_icon(file))
        .child(file_name(&file.name, detail))
        .child(row_end(file_size(file)).w(px(SIZE_WIDTH)).text_right())
        .when(shows_time(files), |row| {
            let time = row_end(ui.clock.short(file.modified));
            row.child(time.w(px(TIME_WIDTH)).text_right())
        })
        .child(div().w(px(MENU_WIDTH)).flex_none().children(file_menu(
            ui,
            "file-menu",
            file,
            path,
            may(ui),
            cx,
        )))
        .on_click(on_click(cx, move |shell, _, cx| {
            if opens {
                shell.open_folder(clicked.clone(), cx);
            } else {
                shell.state.access.files.choose(Some(clicked.clone()));
                cx.notify();
            }
        }))
}

/// Folders have no size of their own.
fn file_size(file: &DeviceFile) -> String {
    match file.kind {
        DeviceFileKind::File => size_words(file.size),
        _ => String::new(),
    }
}
