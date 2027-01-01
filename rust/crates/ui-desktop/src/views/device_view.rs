//! One device, as large as the Devices page: charts, processes, services, packages, disks,
//! network and cron. Only the open part is loaded.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, empty_state, icon, icon_tile, note, quiet_button, quiet_link,
    secondary_button, section, section_title, segment, segments, sheet, small, solid, status_dot,
    tab, tabs, theme,
};
use labtether_ui_state::{
    DevicePart, DeviceView, HistoryWindow, NodeRecord, PartContent, ProcessSort,
};

use super::device_rows::{device_icon, problem_words, what_it_is};
use super::devices::details::{page_buttons, section_beside_charts};
use super::devices::{device_words, node_tone};
use super::frame::PANEL_WIDTH;
use super::long_list::different_rows;
use super::parts::{on_click, row_end};
use super::{PageView, Ui, device_charts, device_lists, device_packages, device_services};
use crate::DesktopShell;

/// The facts stand beside the charts from here on, and below them on a narrow page.
const WIDE: f32 = 1000.0;
/// As wide as the panel beside a list.
const PANEL: f32 = 320.0;

pub(super) fn render(
    ui: &Ui,
    view: &DeviceView,
    node: &NodeRecord,
    cx: &Context<DesktopShell>,
) -> PageView {
    let mut page = if view.part == DevicePart::Overview {
        overview(ui, view, node, cx)
    } else if node.connected {
        content(ui, view, node, cx)
    } else {
        device_lists::nothing("Not connected")
    };
    page.heading = Some(heading(ui, node, cx));
    page.toolbar_if(toolbar(ui, view, node, cx))
}

fn overview(ui: &Ui, view: &DeviceView, node: &NodeRecord, cx: &Context<DesktopShell>) -> PageView {
    let usage = section(
        section_title("Usage")
            .min_h(px(32.0))
            .child(windows(view, cx)),
        content(ui, view, node, cx).body,
    );
    let facts = section_beside_charts(ui, node, cx);
    if is_wide(ui) {
        let key = format!("facts-{}", node.asset_id);
        return PageView::new(usage).panel(key, Some(facts.w(px(PANEL))));
    }
    let blocks = div().flex().flex_col().flex_none().gap(px(28.0));
    PageView::new(blocks.child(usage).child(facts))
}

fn is_wide(ui: &Ui) -> bool {
    ui.page_width >= WIDE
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
        PartContent::History(history) => {
            let beside = if is_wide(ui) { PANEL_WIDTH } else { 0.0 };
            let width = ui.page_width - beside;
            PageView::new(device_charts::render(ui, node, history, width))
        }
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
        PartContent::Disks(mounts) => device_lists::disks(ui, mounts),
        PartContent::Network(interfaces) => device_lists::network(interfaces),
        PartContent::Cron(rows) => match rows.shown_count() {
            0 => empty("No cron jobs"),
            count => device_lists::cron(count, cx),
        },
    }
}

/// The way back, and below it the device with what it is, or what is wrong with it.
fn heading(ui: &Ui, node: &NodeRecord, cx: &Context<DesktopShell>) -> Div {
    let back = quiet_link("device-view-back", "Devices")
        .on_click(on_click(cx, |shell, _, cx| shell.close_device_view(cx)));
    let tone = node_tone(node);
    let words = if matches!(tone, Tone::Warn | Tone::Bad) {
        problem_words(tone).child(device_words(ui, node))
    } else {
        div().child(what_it_is(node, None))
    };
    let back = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .text_meta()
        .text_color(solid(theme().text2))
        .child(back)
        .child(icon(Icon::Right, 14.0, solid(theme().text3)));
    let name = div()
        .flex_1()
        .min_w(px(0.0))
        .child(
            div()
                .text_title()
                .truncate()
                .child(ui.state.device_name(&node.asset_id).to_owned()),
        )
        .child(div().text_meta().truncate().child(words));
    div()
        .debug_selector(|| "device-view".to_owned())
        .flex()
        .flex_none()
        .flex_col()
        .gap(px(8.0))
        .child(back)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(icon_tile(device_icon(node), 40.0, tone).mr(px(4.0)))
                .child(name)
                .children(page_buttons(ui, node, cx)),
        )
}

/// The parts of the device, and below them what belongs to the open one.
fn toolbar(
    ui: &Ui,
    view: &DeviceView,
    node: &NodeRecord,
    cx: &Context<DesktopShell>,
) -> Option<Div> {
    let parts = ui.state.device_parts(node);
    let has_choice = parts.len() > 1;
    let parts = parts.into_iter().map(|part| {
        tab(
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
    let change = change
        .filter(|_| view.part == DevicePart::Packages)
        .filter(|change| change.is_running() || !device_packages::was_asked(ui, node))
        .map(|change| device_packages::last_change(ui, change));
    let lines: Vec<Div> = has_choice
        .then(|| tabs().children(parts))
        .into_iter()
        .chain(options)
        .chain(change)
        .chain(stale)
        .collect();
    (!lines.is_empty()).then(|| div().flex().flex_col().gap(px(16.0)).children(lines))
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
        // Its words start where the lines below start.
        return Some(bar().child(back.ml(px(-10.0))).child(name));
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
