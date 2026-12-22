//! Packages of a device: what can be updated, what is installed and how the last change went.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, Stateful, Styled, div, px,
};
use labtether_ui_kit::{ButtonKind, TextStyles, Tone, list_row, solid, status_dot};
use labtether_ui_state::device_details::{PackageChangeRecord, PackageRecord};
use labtether_ui_state::{DeviceAction, DeviceView, HubAction, NodeRecord, PartContent, Target};

use super::device_lists::{Column, end_cell, headings, nothing, text_cell};
use super::long_list::{Row, equal_rows};
use super::parts::hub_button;
use super::{PageView, Ui};
use crate::DesktopShell;

const VERSION_WIDTH: f32 = 176.0;
const BUTTON_WIDTH: f32 = 88.0;

pub(super) fn list(view: &DeviceView, count: usize, cx: &Context<DesktopShell>) -> PageView {
    if count == 0 && is_changing(view) {
        // The line above says so, and the lists come back when the device is done.
        return PageView::new(div());
    }
    if count == 0 {
        return nothing(match () {
            () if !view.query.trim().is_empty() => "No matches",
            () if view.installed => "No packages",
            () => "No updates",
        });
    }
    let row: Row = |ui, index, cx| {
        let (view, node) = ui.state.open_view()?;
        let PartContent::Packages(rows) = &view.content else {
            return None;
        };
        let package = rows.shown_at(index)?;
        Some(package_row(ui, view, node, package, cx).into_any_element())
    };
    let installed = Column::Text("Installed", VERSION_WIDTH);
    let headings = if view.installed {
        headings("Name", &[installed], 0.0)
    } else {
        let columns = [installed, Column::Text("Available", VERSION_WIDTH)];
        headings("Name", &columns, BUTTON_WIDTH)
    };
    equal_rows("device-packages", count, Some(headings), row, cx)
}

fn package_row(
    ui: &Ui,
    view: &DeviceView,
    node: &NodeRecord,
    package: &PackageRecord,
    cx: &Context<DesktopShell>,
) -> impl IntoElement {
    let name = &package.name;
    let row = list_row(format!("package-row-{name}"))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_name()
                .truncate()
                .child(name.clone()),
        )
        .child(text_cell(VERSION_WIDTH, package.version.clone()));
    if view.installed {
        return row;
    }
    let button = update_button(ui, view, node, vec![name.clone()], cx);
    row.child(text_cell(VERSION_WIDTH, package.available_version.clone()))
        .child(end_cell(BUTTON_WIDTH).children(button))
}

/// The button that updates `packages`, or all of them when there are none. The device changes
/// its packages one time after the other, so it goes while a change runs.
pub(super) fn update_button(
    ui: &Ui,
    view: &DeviceView,
    node: &NodeRecord,
    packages: Vec<String>,
    cx: &Context<DesktopShell>,
) -> Option<Stateful<Div>> {
    let id = packages.first().map_or_else(
        || "update-all-packages".to_owned(),
        |name| format!("update-package-{name}"),
    );
    let device = Target::new(&*node.asset_id, ui.state.device_name(&node.asset_id));
    let action = HubAction::Device(DeviceAction::UpdatePackages { device, packages });
    if (was_asked(ui, node) || is_changing(view)) && !ui.state.is_pending(&action) {
        return None;
    }
    hub_button(ui, id, action, ButtonKind::Secondary, cx)
}

/// Whether an update was sent and the Hub has not answered yet.
pub(super) fn was_asked(ui: &Ui, node: &NodeRecord) -> bool {
    ui.state.pending.iter().any(|pending| {
        matches!(pending, HubAction::Device(DeviceAction::UpdatePackages { device, .. })
            if device.id == node.asset_id)
    })
}

fn is_changing(view: &DeviceView) -> bool {
    view.package_change
        .as_ref()
        .is_some_and(PackageChangeRecord::is_running)
}

/// How the latest change went, in full: the reason of a failure is what a person needs.
pub(super) fn last_change(ui: &Ui, change: &PackageChangeRecord) -> Div {
    let (tone, words) = change_words(change, |unix| ui.clock.short(unix));
    div()
        .debug_selector(|| "package-change".to_owned())
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.0))
        .text_body()
        .text_color(solid(tone.word()))
        .child(div().pt(px(6.0)).child(status_dot(tone)))
        .child(div().flex_1().min_w(px(0.0)).child(words))
}

fn change_words(change: &PackageChangeRecord, time: impl Fn(i64) -> String) -> (Tone, String) {
    let packages = match change.packages.as_slice() {
        [] => "all packages".to_owned(),
        [one] => one.clone(),
        many => format!("{} packages", many.len()),
    };
    let (doing, done, noun) = match change.action.as_str() {
        "install" => ("Installing", "Installed", "Installation"),
        _ => ("Updating", "Updated", "Update"),
    };
    if change.is_running() {
        let since = time(change.started_unix);
        return (Tone::Neutral, format!("{doing} {packages} since {since}"));
    }
    let at = time(change.finished_unix.unwrap_or(change.started_unix));
    let restart = if change.reboot_required {
        " The device needs a restart."
    } else {
        ""
    };
    if change.state == "succeeded" {
        let tone = if change.reboot_required {
            Tone::Warn
        } else {
            Tone::Ok
        };
        return (tone, format!("{done} {packages} at {at}.{restart}"));
    }
    // The Hub's sentence starts with "nas01 could not update curl: ", which stands here already.
    let reason = match change.error.split_once(": ") {
        Some((start, reason)) if start.contains(" could not ") => reason,
        _ => &change.error,
    };
    let words = format!(
        "{noun} of {packages} failed at {at}. {}{restart}",
        reason.trim()
    );
    (Tone::Bad, words.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: an update that failed reads like one that worked, or hides why.
    #[test]
    fn a_failed_update_says_when_and_why() {
        let mut change = PackageChangeRecord {
            action: "update".to_owned(),
            packages: vec!["curl".to_owned()],
            state: "failed".to_owned(),
            error: "nas01 could not update curl: No space left on device.".to_owned(),
            reboot_required: false,
            started_unix: 1,
            finished_unix: Some(2),
        };
        let time = |unix: i64| format!("14:0{unix}");
        let (tone, words) = change_words(&change, time);
        assert_eq!(tone, Tone::Bad);
        assert_eq!(
            words,
            "Update of curl failed at 14:02. No space left on device."
        );
        change.state = "succeeded".to_owned();
        change.packages.clear();
        change.reboot_required = true;
        let (tone, words) = change_words(&change, time);
        assert_eq!(tone, Tone::Warn);
        assert_eq!(
            words,
            "Updated all packages at 14:02. The device needs a restart."
        );
    }
}
