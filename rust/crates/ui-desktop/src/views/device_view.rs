//! One device, as large as the Devices page: charts, processes, services, packages, disks,
//! network and cron. Only the open part is loaded.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, empty_state, icon, icon_tile, note, quiet_button, quiet_link,
    secondary_button, segment, segments, sheet, small, solid, status_dot, theme,
};
use labtether_ui_state::{
    DevicePart, DeviceView, HistoryWindow, NodeRecord, PartContent, ProcessSort,
};

use super::device_rows::device_icon;
use super::devices::{device_words, node_tone};
use super::long_list::different_rows;
use super::parts::{on_click, row_end, state_word};
use super::{PageView, Ui, device_charts, device_lists, device_packages, device_services};
use crate::DesktopShell;

pub(super) fn render(
    ui: &Ui,
    view: &DeviceView,
    node: &NodeRecord,
    cx: &Context<DesktopShell>,
) -> PageView {
    let mut page = if node.connected || view.part == DevicePart::Overview {
        content(ui, view, node, cx)
    } else {
        device_lists::nothing("Not connected")
    };
    page.heading = Some(heading(ui, node, cx));
    page.toolbar(toolbar(ui, view, node, cx))
}

fn content(ui: &Ui, view: &DeviceView, node: &NodeRecord, cx: &Context<DesktopShell>) -> PageView {
    let empty = |words| {
        let searches = !view.query.trim().is_empty();
        device_lists::nothing(if searches { "No matches" } else { words })
    };
    match &view.content {
        PartContent::Loading => PageView::new(sheet().child(note("Loading"))),
        PartContent::Failed(failure) => {
            let reason = failure.message(&ui.state.settings.hub_url);
            let retry = small(secondary_button("device-part-retry", "Retry"))
                .on_click(on_click(cx, |shell, _, cx| {
                    shell.change_device_view(DeviceView::reload, cx)
                }));
            PageView::new(sheet().child(empty_state(reason, "").child(retry)))
        }
        PartContent::History(history) => PageView::new(device_charts::render(ui, node, history)),
        PartContent::Processes(rows) => match rows.shown_count() {
            0 => empty("No processes"),
            count => device_lists::processes(count, cx),
        },
        PartContent::Services(rows) => match rows.shown_count() {
            0 => empty("No services"),
            count => device_services::list(count, cx),
        },
        PartContent::ServiceLog(rows) => match rows.shown_count() {
            0 => empty("No log lines"),
            _ => different_rows(ui, ui.service_log_list, rows, device_services::LOG_ROW, cx),
        },
        PartContent::Packages(rows) => device_packages::list(view, rows.shown_count(), cx),
        PartContent::Disks(mounts) => device_lists::disks(mounts),
        PartContent::Network(interfaces) => device_lists::network(interfaces),
        PartContent::Cron(rows) => match rows.shown_count() {
            0 => empty("No cron jobs"),
            count => device_lists::cron(count, cx),
        },
    }
}

/// "Devices > nas01", with the state of the device after it.
fn heading(ui: &Ui, node: &NodeRecord, cx: &Context<DesktopShell>) -> Div {
    let back = quiet_link("device-view-back", "Devices")
        .on_click(on_click(cx, |shell, _, cx| shell.close_device_view(cx)));
    div()
        .debug_selector(|| "device-view".to_owned())
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .min_h(px(32.0))
        .child(
            div()
                .flex_none()
                .text_title()
                .text_color(solid(theme().text3))
                .child(back),
        )
        .child(icon(Icon::Right, 16.0, solid(theme().text3)))
        .child(icon_tile(device_icon(node), 32.0, node_tone(node)).mx(px(2.0)))
        .child(
            div()
                .min_w(px(0.0))
                .text_title()
                .truncate()
                .child(ui.state.device_name(&node.asset_id).to_owned()),
        )
        .child(
            state_word(node_tone(node), device_words(ui, node))
                .pl(px(4.0))
                .flex_1()
                .min_w(px(0.0))
                .truncate(),
        )
}

fn toolbar(ui: &Ui, view: &DeviceView, node: &NodeRecord, cx: &Context<DesktopShell>) -> Div {
    let parts = ui.state.device_parts(node);
    let has_choice = parts.len() > 1;
    let parts = parts.into_iter().map(|part| {
        segment(
            format!("device-part-{}", part.area()),
            part.label(),
            view.part == part,
        )
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.open_device_part(part, cx)
        }))
    });
    let options = (node.connected && view.part != DevicePart::Overview)
        .then(|| options(ui, view, node, cx))
        .flatten();
    let stale = view.stale.as_ref().map(|failure| {
        let reason = failure.message(&ui.state.settings.hub_url);
        div()
            .debug_selector(|| "device-part-stale".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(status_dot(Tone::Bad))
            .child(div().flex_1().min_w(px(0.0)).text_body().child(reason))
    });
    // The result of an older change says nothing about the one that was asked for now.
    let change = view.package_change.as_ref();
    let change =
        change.filter(|change| change.is_running() || !device_packages::was_asked(ui, node));
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            bar()
                .justify_between()
                .children(has_choice.then(|| segments().children(parts)))
                .when(view.part == DevicePart::Overview, |bar| {
                    bar.child(windows(view, cx))
                }),
        )
        .children(options)
        .when(view.part == DevicePart::Packages, |lines| {
            lines.children(change.map(|change| device_packages::last_change(ui, change)))
        })
        .children(stale)
}

fn bar() -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
}

/// The second line: the filter and what belongs to the open part.
fn options(
    ui: &Ui,
    view: &DeviceView,
    node: &NodeRecord,
    cx: &Context<DesktopShell>,
) -> Option<Div> {
    if let Some(service) = &view.log_of {
        let back = small(quiet_button("service-log-close", "All services")).on_click(on_click(
            cx,
            |shell, _, cx| {
                shell.change_device_view(|view| view.show(|view| view.log_of = None), cx);
            },
        ));
        let name = div().text_name().truncate().child(service.clone());
        return Some(bar().child(back).child(name));
    }
    if !view.part.has_filter() {
        return None;
    }
    let extra: Vec<AnyElement> = match view.part {
        DevicePart::Processes => vec![sorts(view, cx).into_any_element()],
        DevicePart::Packages => {
            let has_updates =
                matches!(&view.content, PartContent::Packages(rows) if !rows.is_empty());
            let update = (!view.installed && has_updates)
                .then(|| device_packages::update_button(ui, view, node, Vec::new(), cx))
                .flatten();
            let lists = package_lists(view, cx).into_any_element();
            std::iter::once(lists)
                .chain(update.map(IntoElement::into_any_element))
                .collect()
        }
        _ => Vec::new(),
    };
    Some(
        bar()
            .child(
                div()
                    .w(px(300.0))
                    .child(ui.inputs.device_part_filter.clone()),
            )
            .children(shortened(view).map(row_end))
            .child(div().flex_1())
            .children(extra),
    )
}

/// Says so when the device did not send all rows.
fn shortened(view: &DeviceView) -> Option<String> {
    let total = view.total?;
    match &view.content {
        PartContent::Processes(rows) => {
            let by = view.sort.label();
            Some(format!("First {} of {total} by {by}", rows.len()))
        }
        PartContent::Services(rows) => Some(format!("First {} of {total}", rows.len())),
        PartContent::Packages(rows) => Some(format!("First {} of {total}", rows.len())),
        PartContent::Cron(rows) => Some(format!("First {} of {total}", rows.len())),
        _ => None,
    }
}

fn windows(view: &DeviceView, cx: &Context<DesktopShell>) -> Div {
    segments().children(HistoryWindow::ALL.into_iter().map(|window| {
        let id = format!("device-window-{}", window.word());
        segment(id, window.label(), view.window == window).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.change_device_view(|view| view.show(|view| view.window = window), cx);
            },
        ))
    }))
}

fn sorts(view: &DeviceView, cx: &Context<DesktopShell>) -> Div {
    let choices = [ProcessSort::Cpu, ProcessSort::Memory];
    segments().children(choices.into_iter().map(|sort| {
        let id = format!("process-sort-{}", sort.word());
        segment(id, sort.label(), view.sort == sort).on_click(on_click(cx, move |shell, _, cx| {
            shell.change_device_view(|view| view.show(|view| view.sort = sort), cx);
        }))
    }))
}

fn package_lists(view: &DeviceView, cx: &Context<DesktopShell>) -> Div {
    let choices = [
        ("packages-updates", "Updates", false),
        ("packages-installed", "Installed", true),
    ];
    segments().children(choices.into_iter().map(|(id, label, installed)| {
        segment(id, label, view.installed == installed).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.change_device_view(|view| view.show(|view| view.installed = installed), cx);
            },
        ))
    }))
}
