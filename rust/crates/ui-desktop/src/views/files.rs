//! Files: choose a device, walk through its folders, and look at one file or folder.

mod dialog;
mod one_file;
mod transfers;

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::files::{DeviceFile, DeviceFileKind};
use labtether_ui_kit::{
    ButtonKind, Icon, TextStyles, Tone, button, clickable, empty_state, icon, icon_button, link,
    list_row, note, primary_button, secondary_button, sheet, small, solid, theme,
};
use labtether_ui_state::files::{
    FILES_FEATURE, FileColumn, FileQuestion, FilesState, kind_word, parent, size_words,
};
use labtether_ui_state::{NodeRecord, Target, platform_label};

pub(super) use dialog::{render as dialog, width};
use one_file::{details, file_menu};

use super::device_rows::device_choice;
use super::long_list::{Row, equal_rows};
use super::parts::{no_rows, on_click, one_line, row_end, state_word};
use super::{PageView, Ui};
use crate::DesktopShell;

const SIZE_WIDTH: f32 = 84.0;
const TIME_WIDTH: f32 = 96.0;
/// The menu at the end of a row.
const MENU_WIDTH: f32 = 28.0;

fn offers_files(node: &NodeRecord) -> bool {
    node.connected && node.capabilities.iter().any(|name| name == FILES_FEATURE)
}

/// The button "Files" for a connected device that offers them.
pub(super) fn open_button(
    ui: &Ui,
    node: &NodeRecord,
    cx: &Context<DesktopShell>,
) -> Option<Stateful<Div>> {
    if !offers_files(node) || !ui.state.can("files:read") {
        return None;
    }
    let device = Target::new(&*node.asset_id, ui.state.device_name(&node.asset_id));
    Some(
        small(secondary_button("device-files", "Files"))
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.open_files_of(device.clone(), cx)
            })),
    )
}

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    if !ui.state.has_synced() {
        return PageView::new(no_rows(ui, div, cx));
    }
    if !ui.state.can("files:read") {
        return PageView::new(
            sheet().child(empty_state("You do not have access to this page", "")),
        );
    }
    let files = &ui.state.access.files;
    match files.device() {
        Some(device) => folder(ui, files, device, cx),
        None => devices(ui, cx),
    }
}

fn devices(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let places: Vec<usize> = ui
        .state
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| offers_files(node))
        .map(|(idx, _)| idx)
        .collect();
    if places.is_empty() {
        return PageView::new(
            sheet().child(empty_state("No connected device offers its files", "")),
        )
        .toolbar_if(transfers::render(ui, cx));
    }
    let count = places.len();
    let row = move |ui: &Ui, index: usize, cx: &Context<DesktopShell>| {
        let node = ui.state.nodes.get(*places.get(index)?)?;
        let name = ui.state.device_name(&node.asset_id).to_owned();
        let device = Target::new(&*node.asset_id, &*name);
        Some(
            device_choice(
                ui,
                format!("files-device-{}", node.asset_id),
                node,
                platform_label(&node.platform),
                false,
            )
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.open_files_of(device.clone(), cx);
            }))
            .into_any_element(),
        )
    };
    equal_rows("files-devices", count, None, row, cx).toolbar_if(transfers::render(ui, cx))
}

/// What a person can do with the files on screen.
#[derive(Clone, Copy)]
struct May {
    read: bool,
    change: bool,
}

fn may(ui: &Ui) -> May {
    let device = ui.state.access.files.device();
    let node = device.and_then(|device| ui.state.node(&device.id));
    let read = node.is_some_and(offers_files);
    May {
        read,
        change: read && ui.state.can("files:write"),
    }
}

fn folder(ui: &Ui, files: &FilesState, device: &Target, cx: &Context<DesktopShell>) -> PageView {
    let may = may(ui);
    let row: Row = |ui, index, cx| {
        let files = &ui.state.access.files;
        Some(file_row(ui, files, files.files().shown_at(index)?, cx).into_any_element())
    };
    let count = files.files().shown_count();
    let page = if let Some(reason) = files.failure() {
        let retry = small(secondary_button("files-retry", "Retry"));
        let retry = retry.on_click(on_click(cx, |shell, _, cx| {
            shell.reload_files();
            cx.notify();
        }));
        let reason = empty_state(reason.to_owned(), "").child(retry);
        PageView::new(
            sheet()
                .debug_selector(|| "files-failure".to_owned())
                .child(reason),
        )
    } else if count > 0 {
        let page = equal_rows("files", count, Some(headings(ui, files, cx)), row, cx);
        in_folder(files, page)
    } else if files.path().is_empty() {
        PageView::new(sheet().child(note("Loading")))
    } else {
        let words = if !files.name_filter().is_empty() || files.found().is_some() {
            "No matches"
        } else {
            "This folder is empty"
        };
        PageView::new(sheet().child(empty_state(words, "")))
    };
    let can_add = may.change && files.failure().is_none() && files.found().is_none();
    let page = if can_add && !files.path().is_empty() {
        let new = secondary_button("files-new-folder", "New folder");
        let upload = primary_button("files-upload", "Upload");
        page.action(new.on_click(on_click(cx, |shell, window, cx| {
            let folder = shell.state.access.files.path().to_owned();
            shell.ask_about_file(FileQuestion::NewFolder(folder), window, cx);
        })))
        .action(upload.on_click(on_click(cx, |shell, _, cx| shell.choose_uploads(cx))))
    } else {
        page
    };
    let chosen = files.chosen_path().unwrap_or_default().to_owned();
    let panel = files.chosen_file();
    page.toolbar(toolbar(ui, files, device, may, cx))
        .panel(chosen, panel.map(|file| details(ui, files, file, may, cx)))
}

/// Each folder has its own place to scroll to, and a filter starts at the top.
fn in_folder(files: &FilesState, mut page: PageView) -> PageView {
    let found = files.found().unwrap_or_default();
    let (filter, path) = (files.name_filter(), files.path());
    let id = format!("folder-{found}-{filter}-{path}");
    page.body = div()
        .id(SharedString::from(id))
        .flex()
        .flex_col()
        .flex_shrink_1()
        .min_h(px(0.0))
        .child(page.body)
        .into_any_element();
    page
}

fn toolbar(
    ui: &Ui,
    files: &FilesState,
    device: &Target,
    may: May,
    cx: &Context<DesktopShell>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .children(transfers::render(ui, cx))
        .child(breadcrumbs(files, device, may, cx))
        .child(filters(ui, files, cx))
}

/// "All devices / nas01 / /srv / media".
fn breadcrumbs(files: &FilesState, device: &Target, may: May, cx: &Context<DesktopShell>) -> Div {
    let slash = || div().flex_none().text_meta().child("/");
    let mut row = div()
        .debug_selector(|| "files-path".to_owned())
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .text_body()
        .child(
            link("files-all-devices", "All devices")
                .on_click(on_click(cx, |shell, _, cx| shell.leave_device_files(cx))),
        )
        .child(slash());
    // The first folder is what the name of the device opens.
    let crumbs: Vec<_> = files
        .breadcrumbs()
        .into_iter()
        .filter(|crumb| crumb.path != "/")
        .collect();
    let here = |label: String| div().min_w(px(0.0)).text_name().truncate().child(label);
    row = if crumbs.is_empty() {
        row.child(here(device.name.clone()))
    } else {
        row.child(
            link("files-first-folder", device.name.clone())
                .on_click(on_click(cx, |shell, _, cx| {
                    shell.open_folder(String::new(), cx)
                })),
        )
    };
    let last = crumbs.len().saturating_sub(1);
    for (index, crumb) in crumbs.into_iter().enumerate() {
        row = row.child(slash()).child(if index == last {
            here(crumb.label).into_any_element()
        } else {
            let path = crumb.path;
            link(format!("files-crumb-{index}"), crumb.label)
                .on_click(on_click(cx, move |shell, _, cx| {
                    shell.open_folder(path.clone(), cx);
                }))
                .into_any_element()
        });
    }
    let words = if !may.read {
        Some(state_word(Tone::Bad, "Not connected"))
    } else if files.is_loading() {
        Some(row_end("Loading"))
    } else {
        None
    };
    row.child(div().flex_1()).children(words)
}

fn filters(ui: &Ui, files: &FilesState, cx: &Context<DesktopShell>) -> Div {
    let hidden = if files.show_hidden() {
        "Leave out hidden files"
    } else {
        "Show hidden files"
    };
    let can_search = !files.name_filter().is_empty() && files.found().is_none();
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .child(div().w(px(260.0)).child(ui.inputs.files_filter.clone()))
        .when(can_search, |row| {
            row.child(
                secondary_button("files-search", "Search subfolders")
                    .on_click(on_click(cx, |shell, _, cx| shell.search_files_below(cx))),
            )
        })
        .children(files.found().map(|text| {
            let clear = icon_button("files-end-search", Icon::Close, "End search");
            let clear = clear.on_click(on_click(cx, |shell, _, cx| {
                let path = shell.state.access.files.path().to_owned();
                shell.open_folder(path, cx);
            }));
            div()
                .debug_selector(|| "files-found".to_owned())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .h(px(32.0))
                .pl(px(11.0))
                .pr(px(2.0))
                .rounded(px(8.0))
                .bg(solid(theme().selected))
                .text_body()
                .child(SharedString::from(text.to_owned()))
                .child(clear)
        }))
        .children(files.truncated().then(|| {
            let shown = files.files().len();
            row_end(format!("The first {shown} files"))
        }))
        .child(div().flex_1())
        .child(
            button("files-hidden", hidden, ButtonKind::Secondary)
                .on_click(on_click(cx, |shell, _, cx| shell.toggle_hidden_files(cx))),
        )
        .child(
            icon_button("files-reload", Icon::Refresh, "Load again").on_click(on_click(
                cx,
                |shell, _, cx| {
                    shell.reload_files();
                    cx.notify();
                },
            )),
        )
}

/// The panel takes the room of the time, and shows it.
fn shows_time(files: &FilesState) -> bool {
    files.chosen_path().is_none()
}

fn headings(_: &Ui, files: &FilesState, cx: &Context<DesktopShell>) -> Div {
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

fn file_row(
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
