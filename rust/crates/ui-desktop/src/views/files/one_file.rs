//! One file or folder: what can be done with it, and its details beside the list.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::files::{DeviceFile, DeviceFileKind};
use labtether_ui_kit::{detail_panel, key_value, secondary_button, small};
use labtether_ui_state::files::{FileQuestion, FilesState, kind_word, parent, size_words};

use super::super::Ui;
use super::super::parts::{ActionMenu, close_panel, on_click};
use super::May;
use crate::DesktopShell;

/// The preview only shows the start of larger files.
const PREVIEW_UP_TO: u64 = 1_000_000;

pub(super) fn file_menu(
    ui: &Ui,
    place: &str,
    file: &DeviceFile,
    path: String,
    may: May,
    cx: &Context<DesktopShell>,
) -> Option<impl IntoElement> {
    let is_file = file.kind == DeviceFileKind::File;
    let ask = |question: fn(String) -> FileQuestion| {
        let path = path.clone();
        move |shell: &mut DesktopShell,
              window: &mut gpui::Window,
              cx: &mut Context<DesktopShell>| {
            shell.ask_about_file(question(path.clone()), window, cx);
        }
    };
    let (rename, move_to, copy) = (
        ask(FileQuestion::Rename),
        ask(FileQuestion::Move),
        ask(FileQuestion::Copy),
    );
    let (download, delete) = (path.clone(), path.clone());
    let details = path.clone();
    let is_folder = file.kind == DeviceFileKind::Folder;
    ActionMenu::new(ui, format!("{place}-{path}"), &file.name, cx)
        .when(
            place == "file-menu" && file.kind.opens_as_folder(),
            |menu| {
                menu.item("Details", move |shell, _, cx| {
                    shell.state.access.files.choose(Some(details.clone()));
                    cx.notify();
                })
            },
        )
        .when(is_file && may.read, |menu| {
            menu.item("Download", move |shell, _, cx| {
                shell.choose_download(download.clone(), cx);
            })
        })
        .when(may.change, |menu| {
            menu.item("Rename", rename)
                .item("Move", move_to)
                .item("Copy", copy)
                .danger_item("Delete", move |shell, window, cx| {
                    let path = delete.clone();
                    shell.ask_about_file(FileQuestion::Delete { path, is_folder }, window, cx);
                })
        })
        .build()
}

pub(super) fn details(
    ui: &Ui,
    files: &FilesState,
    file: &DeviceFile,
    may: May,
    cx: &Context<DesktopShell>,
) -> Div {
    let path = files.path_of(file);
    let is_file = file.kind == DeviceFileKind::File;
    let (download, preview, open) = (path.clone(), path.clone(), path.clone());
    let menu = file_menu(ui, "file-actions", file, path.clone(), may, cx);
    let can_preview = is_file && may.read && (1..=PREVIEW_UP_TO).contains(&file.size);
    let has_actions = menu.is_some() || (is_file && may.read) || file.kind.opens_as_folder();
    detail_panel(file.name.clone(), close_panel(cx))
        .debug_selector(|| "file-detail".to_owned())
        .when(has_actions, |panel| {
            panel.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .when(file.kind.opens_as_folder(), |row| {
                        row.child(
                            small(secondary_button("file-open", "Open"))
                                .on_click(on_click(cx, move |shell, _, cx| {
                                    shell.open_folder(open.clone(), cx)
                                })),
                        )
                    })
                    .when(is_file && may.read, |row| {
                        let button = small(secondary_button("file-download", "Download"));
                        row.child(button.on_click(on_click(cx, move |shell, _, cx| {
                            shell.choose_download(download.clone(), cx);
                        })))
                    })
                    .when(can_preview, |row| {
                        let button = small(secondary_button("file-preview", "Preview"));
                        row.child(button.on_click(on_click(cx, move |shell, window, cx| {
                            shell.preview_file(preview.clone(), window, cx);
                        })))
                    })
                    .child(div().flex_1())
                    .children(menu),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .children(kind_word(file.kind).map(|word| key_value("Type", word)))
                .when(is_file, |rows| {
                    rows.child(key_value("Size", size_words(file.size)))
                })
                .child(key_value("Modified", ui.clock.log(file.modified)))
                .child(key_value("Folder", parent(&path).to_owned())),
        )
}
