//! Files: choose a device, walk through its folders, and look at one file or folder.

mod dialog;
mod heading;
mod one_file;
mod rows;
mod transfers;

use gpui::{
    Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, empty_state, icon_button, icon_tile, note, primary_button, quiet_link,
    secondary_button, sheet, small, solid, theme,
};
use labtether_ui_state::files::{FILES_FEATURE, FileQuestion, FilesState};
use labtether_ui_state::{NodeRecord, Target, platform_label};

pub(super) use dialog::{render as dialog, width};
pub(super) use heading::heading;
use one_file::details;
use rows::{file_row, headings};

use super::device_rows::{device_choice, device_icon};
use super::long_list::{Row, equal_rows};
use super::parts::{no_rows, on_click, row_end};
use super::{PageView, Ui};
use crate::DesktopShell;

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
        let page = equal_rows("files", count, Some(headings(files, cx)), row, cx);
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
    let mut page = if can_add && !files.path().is_empty() {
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
    page.heading = Some(title(ui, device, may, cx));
    let chosen = files.chosen_path().unwrap_or_default().to_owned();
    let panel = files.chosen_file();
    page.toolbar(toolbar(ui, files, cx))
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

/// "Files > nas01".
fn title(ui: &Ui, device: &Target, may: May, cx: &Context<DesktopShell>) -> Div {
    let back = quiet_link("files-all-devices", "Files")
        .on_click(on_click(cx, |shell, _, cx| shell.leave_device_files(cx)));
    let (tone, state) = if may.read {
        (Tone::Neutral, None)
    } else {
        (Tone::Bad, Some((Tone::Bad, "Not connected".to_owned())))
    };
    let node = ui.state.node(&device.id);
    let picture = node.map(|node| icon_tile(device_icon(node), 32.0, tone));
    heading(back, picture, device.name.clone(), state)
}

/// The files on their way, and below them where the list is and what it leaves out. The path
/// has a line of its own when there is no room for both.
fn toolbar(ui: &Ui, files: &FilesState, cx: &Context<DesktopShell>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .children(transfers::render(ui, cx))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(12.0))
                .child(path(files, cx))
                .child(filters(ui, files, cx)),
        )
}

/// "/ srv / media". Each folder above the last one opens.
fn path(files: &FilesState, cx: &Context<DesktopShell>) -> Div {
    let slash = || {
        div()
            .flex_none()
            .text_color(solid(theme().text3))
            .child("/")
    };
    let crumbs = files.breadcrumbs();
    let last = crumbs.len().saturating_sub(1);
    let mut row = div()
        .debug_selector(|| "files-path".to_owned())
        .flex()
        .flex_row()
        .flex_wrap()
        .min_w(px(0.0))
        .items_center()
        .gap(px(6.0))
        .text_mono();
    let mut after_slash = true;
    for (index, crumb) in crumbs.into_iter().enumerate() {
        let ends_in_slash = crumb.path == "/";
        if !after_slash {
            row = row.child(slash());
        }
        after_slash = ends_in_slash;
        row = row.child(if index == last {
            div()
                .min_w(px(0.0))
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(crumb.label)
                .into_any_element()
        } else {
            let path = crumb.path;
            quiet_link(format!("files-crumb-{index}"), crumb.label)
                .text_color(solid(theme().text2))
                .on_click(on_click(cx, move |shell, _, cx| {
                    shell.open_folder(path.clone(), cx);
                }))
                .into_any_element()
        });
    }
    let words = if files.is_loading() && !files.path().is_empty() {
        Some("Loading".to_owned())
    } else if files.truncated() {
        Some(format!("First {} files", files.files().len()))
    } else {
        None
    };
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_w(px(260.0))
        .items_center()
        .gap(px(12.0))
        .child(row)
        .children(words.map(row_end))
}

fn filters(ui: &Ui, files: &FilesState, cx: &Context<DesktopShell>) -> Div {
    let hidden = if files.show_hidden() {
        "Hide hidden files"
    } else {
        "Show hidden files"
    };
    let can_search = !files.name_filter().is_empty() && files.found().is_none();
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .children(files.found().map(|text| found(text, cx)))
        .when(can_search, |row| {
            row.child(
                secondary_button("files-search", "Search subfolders")
                    .on_click(on_click(cx, |shell, _, cx| shell.search_files_below(cx))),
            )
        })
        .child(div().w(px(220.0)).child(ui.inputs.files_filter.clone()))
        .child(
            secondary_button("files-hidden", hidden)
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

/// What the list was searched for, until a person ends the search.
fn found(text: &str, cx: &Context<DesktopShell>) -> Div {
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
        .max_w(px(220.0))
        .pl(px(11.0))
        .pr(px(2.0))
        .rounded(px(8.0))
        .bg(solid(theme().selected))
        .text_body()
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .child(SharedString::from(text.to_owned())),
        )
        .child(clear)
}
