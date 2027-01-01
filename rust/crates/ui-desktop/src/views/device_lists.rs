//! What a device says about its processes, disks, network and cron jobs, as tables.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    TextStyles, empty_state, list_row, sheet, solid, tall_row, theme, two_lines,
};
use labtether_ui_state::device_details::{CronRecord, InterfaceRecord, MountRecord, ProcessRecord};
use labtether_ui_state::{
    DesktopState, DeviceAction, HubAction, NodeRecord, PartContent, Rows, Target, TextFilter,
    format_byte_size, title_case,
};

use super::device_rows::Columns;
use super::long_list::{Row, equal_rows};
use super::parts::{ActionMenu, DOT, one_line, row_end};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) const MENU_WIDTH: f32 = 28.0;
const PID_WIDTH: f32 = 64.0;
const USER_WIDTH: f32 = 96.0;
const SHARE_WIDTH: f32 = 56.0;
const SIZE_WIDTH: f32 = 88.0;
const STATE_WIDTH: f32 = 72.0;
const MAC_WIDTH: f32 = 136.0;
const SCHEDULE_WIDTH: f32 = 168.0;
const TIME_WIDTH: f32 = 96.0;
/// Numbers end where the next column starts. Text and bars there need more room before them.
const AFTER_NUMBER: f32 = 12.0;

/// A column of a table. The first one takes the width that is left.
pub(super) enum Column {
    Text(&'static str, f32),
    Number(&'static str, f32),
}

/// The line above a table, with room at the end for the buttons of a row.
pub(super) fn headings(first: &'static str, columns: &[Column], end: f32) -> Div {
    let heading = |label: &'static str| div().flex_none().text_micro().child(label);
    let mut after_number = false;
    div()
        .flex()
        .flex_none()
        .flex_row()
        .gap(px(12.0))
        .px(px(12.0))
        .py(px(8.0))
        .mb(px(4.0))
        .border_b_1()
        .border_color(solid(theme().divider))
        .child(heading(first).flex_1())
        .children(columns.iter().map(|column| match *column {
            Column::Text(label, width) => {
                let space = if after_number { AFTER_NUMBER } else { 0.0 };
                after_number = false;
                heading(label).w(px(space + width)).pl(px(space))
            }
            Column::Number(label, width) => {
                after_number = true;
                heading(label).w(px(width)).text_right()
            }
        }))
        .when(end > 0.0, |line| line.child(div().flex_none().w(px(end))))
}

pub(super) fn text_cell(width: f32, text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .w(px(width))
        .text_meta()
        .truncate()
        .child(text.into())
}

fn number_cell(width: f32, text: impl Into<SharedString>) -> Div {
    text_cell(width, text)
        .text_right()
        .text_color(solid(theme().text))
}

/// The end of a row, as wide as its heading.
pub(super) fn end_cell(width: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(4.0))
        .w(px(width))
}

pub(super) fn nothing(words: &'static str) -> PageView {
    PageView::new(sheet().child(empty_state(words, "")))
}

/// Windows gives no user and no share of the processor, so there the table has no such columns.
#[derive(Clone, Copy)]
struct Known {
    user: bool,
    cpu: bool,
}

impl Known {
    fn of(rows: &Rows<ProcessRecord, TextFilter>) -> Self {
        Self {
            user: rows.shown().any(|process| !process.user.is_empty()),
            cpu: rows.shown().any(|process| process.cpu_pct.is_some()),
        }
    }
}

pub(super) fn processes(
    rows: &Rows<ProcessRecord, TextFilter>,
    cx: &Context<DesktopShell>,
) -> PageView {
    let known = Known::of(rows);
    let row: Row = |ui, index, cx| {
        let (view, node) = ui.state.open_view()?;
        let PartContent::Processes(rows) = &view.content else {
            return None;
        };
        let known = Known::of(rows);
        Some(process_row(ui, node, rows.shown_at(index)?, known, cx).into_any_element())
    };
    let columns: Vec<Column> = [
        Some(Column::Number("PID", PID_WIDTH)),
        known.user.then_some(Column::Text("User", USER_WIDTH)),
        known.cpu.then_some(Column::Number("CPU", SHARE_WIDTH)),
        Some(Column::Number("Memory", SIZE_WIDTH)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let headings = headings("Name", &columns, MENU_WIDTH);
    let count = rows.shown_count();
    equal_rows("device-processes", count, Some(headings), row, cx)
}

fn process_row(
    ui: &Ui,
    node: &NodeRecord,
    process: &ProcessRecord,
    known: Known,
    cx: &Context<DesktopShell>,
) -> impl IntoElement {
    let share = |value: Option<f64>| value.map_or_else(String::new, |value| format!("{value:.1}%"));
    let stop = |force| {
        let device = Target::new(&*node.asset_id, ui.state.device_name(&node.asset_id));
        HubAction::Device(DeviceAction::StopProcess {
            device,
            pid: process.pid,
            name: process.name.clone(),
            force,
        })
    };
    let pid = process.pid;
    let is_stopping = ui.state.is_pending(&stop(false)) || ui.state.is_pending(&stop(true));
    // Process 1 runs the device. The Hub does not stop it.
    let can_stop = DesktopState::device_can(node, "process.stop") && pid > 1;
    let menu = ActionMenu::new(ui, format!("process-{pid}"), &process.name, cx)
        .when(can_stop, |menu| menu.hub(stop(false)).hub(stop(true)))
        .build();
    let memory = u64::try_from(process.mem_rss).unwrap_or_default() * 1024;
    list_row(format!("process-row-{pid}"))
        .child(one_line(process.name.clone(), process.command.clone()))
        .children(is_stopping.then(|| row_end("Stopping")))
        .child(number_cell(PID_WIDTH, pid.to_string()))
        .when(known.user, |row| {
            let user = text_cell(AFTER_NUMBER + USER_WIDTH, process.user.clone());
            row.child(user.pl(px(AFTER_NUMBER)))
        })
        .when(known.cpu, |row| {
            row.child(number_cell(SHARE_WIDTH, share(process.cpu_pct)))
        })
        .child(number_cell(SIZE_WIDTH, format_byte_size(memory)))
        .child(end_cell(MENU_WIDTH).children(menu.filter(|_| !is_stopping)))
}

pub(super) fn disks(ui: &Ui, mounts: &[MountRecord]) -> PageView {
    if mounts.is_empty() {
        return nothing("No disks");
    }
    let bars = Columns::for_width(ui.page_width);
    let space = if bars == Columns::Meters {
        AFTER_NUMBER
    } else {
        0.0
    };
    let columns = [
        Column::Number("Size", SIZE_WIDTH),
        Column::Number("Used", SIZE_WIDTH),
        Column::Number("Free", SIZE_WIDTH),
        bars.column("Full"),
    ];
    let rows = mounts.iter().map(|mount| {
        let detail = joined([&mount.device, &mount.fs_type]);
        tall_row(format!("disk-row-{}", mount.mount_point))
            .child(two_lines(mount.mount_point.clone(), detail))
            .child(number_cell(SIZE_WIDTH, format_byte_size(mount.total)))
            .child(number_cell(SIZE_WIDTH, format_byte_size(mount.used)))
            .child(number_cell(SIZE_WIDTH, format_byte_size(mount.available)))
            .child(
                div()
                    .flex_none()
                    .pl(px(space))
                    .child(bars.share(mount.use_pct)),
            )
    });
    PageView::new(
        sheet()
            .debug_selector(|| "device-disks".to_owned())
            .child(headings("Mounted at", &columns, 0.0))
            .children(rows),
    )
}

pub(super) fn network(interfaces: &[InterfaceRecord]) -> PageView {
    if interfaces.is_empty() {
        return nothing("No network interfaces");
    }
    let columns = [
        Column::Text("State", STATE_WIDTH),
        Column::Text("MAC address", MAC_WIDTH),
        Column::Number("Received", SIZE_WIDTH),
        Column::Number("Sent", SIZE_WIDTH),
    ];
    let rows = interfaces.iter().map(|interface| {
        let addresses = match interface.ips.as_slice() {
            [] => "No address".to_owned(),
            ips => short_first(ips).join(", "),
        };
        tall_row(format!("interface-row-{}", interface.name))
            .child(two_lines(interface.name.clone(), addresses))
            .child(text_cell(STATE_WIDTH, title_case(&interface.state)))
            .child(text_cell(MAC_WIDTH, interface.mac.clone()))
            .child(number_cell(
                SIZE_WIDTH,
                format_byte_size(interface.rx_bytes),
            ))
            .child(number_cell(
                SIZE_WIDTH,
                format_byte_size(interface.tx_bytes),
            ))
    });
    PageView::new(
        sheet()
            .debug_selector(|| "device-network".to_owned())
            .child(headings("Name", &columns, 0.0))
            .children(rows),
    )
}

/// The line has room for one or two addresses: first those that people know a device by, and
/// last those that work only on the same cable.
fn short_first(ips: &[String]) -> Vec<&str> {
    let mut ips: Vec<&str> = ips.iter().map(String::as_str).collect();
    ips.sort_by_key(|ip| {
        (
            ip.to_ascii_lowercase().starts_with("fe80:"),
            ip.contains(':'),
        )
    });
    ips
}

pub(super) fn cron(count: usize, cx: &Context<DesktopShell>) -> PageView {
    let row: Row = |ui, index, _| {
        let (view, _) = ui.state.open_view()?;
        let PartContent::Cron(rows) = &view.content else {
            return None;
        };
        Some(cron_row(ui, index, rows.shown_at(index)?).into_any_element())
    };
    let columns = [
        Column::Text("Schedule", SCHEDULE_WIDTH),
        Column::Text("Last run", TIME_WIDTH),
        Column::Text("Next run", TIME_WIDTH),
    ];
    let headings = headings("Command", &columns, 0.0);
    equal_rows("device-cron", count, Some(headings), row, cx)
}

fn cron_row(ui: &Ui, index: usize, job: &CronRecord) -> impl IntoElement {
    let source = match job.source.as_str() {
        "systemd-timer" => "systemd timer",
        "crontab" => "crontab",
        other => other,
    };
    let time = |text: &str| {
        let known = crate::clock::unix_time(text);
        known.map_or_else(|| "Not known".to_owned(), |unix| ui.clock.short(unix))
    };
    // A timer that systemd has not loaded does not say what it starts.
    let command = match job.command.as_str() {
        "" | "-" => &job.schedule,
        command => command,
    };
    tall_row(format!("cron-row-{index}"))
        .child(two_lines(command.to_owned(), joined([source, &job.user])))
        .child(text_cell(SCHEDULE_WIDTH, job.schedule.clone()))
        .child(text_cell(TIME_WIDTH, time(&job.last_run)))
        .child(text_cell(TIME_WIDTH, time(&job.next_run)))
}

/// Both words with a dot between them, or the one that is there.
fn joined(words: [&str; 2]) -> String {
    let words: Vec<&str> = words.into_iter().filter(|word| !word.is_empty()).collect();
    words.join(DOT)
}

#[cfg(test)]
mod tests {
    use super::short_first;

    /// Risk: the address that a person needs is cut off behind three long ones.
    #[test]
    fn the_known_address_comes_first() {
        let ips = ["fe80::1", "2001:db8::5", "192.0.2.10"].map(str::to_owned);
        assert_eq!(short_first(&ips), ["192.0.2.10", "2001:db8::5", "fe80::1"]);
    }
}
