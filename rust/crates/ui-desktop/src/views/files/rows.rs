//! The list of files: what its columns are called and sorted by, and a row for each file.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::files::{DeviceFile, DeviceFileKind};
use labtether_ui_kit::{Icon, TextStyles, clickable, icon, list_row, solid, theme};
use labtether_ui_state::files::{FileColumn, FilesState, kind_word, parent, size_words};

use super::super::Ui;
use super::super::parts::{on_click, one_line, row_end};
use super::may;
use super::one_file::file_menu;
use crate::DesktopShell;

const SIZE_WIDTH: f32 = 84.0;
const TIME_WIDTH: f32 = 96.0;
/// The menu at the end of a row.
const MENU_WIDTH: f32 = 28.0;

/// The panel takes the room of the time, and shows it.
fn shows_time(files: &FilesState) -> bool {
    files.chosen_path().is_none()
}

pub(super) fn headings(_: &Ui, files: &FilesState, cx: &Context<DesktopShell>) -> Div {
    let heading = |id: &'static str, label: &'static str, column: FileColumn| {
        let sort = files.sort();
        let order = (sort.by == column).then(|| {
            let way = if sort.descending {
                Icon::Down
            } else {
                Icon::Up
            };
            icon(way, 12.0, solid(theme().text3))
        });
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .cursor_pointer()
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
        .h(px(32.0))
        .px(px(12.0))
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
        .child(file_icon(file))
        .child(one_line(SharedString::from(file.name.clone()), detail))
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
