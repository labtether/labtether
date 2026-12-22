//! Services of a device: state, start, stop, restart and the log of one.

use gpui::{Context, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px};
use labtether_ui_kit::{TextStyles, Tone, list_row, quiet_button, small, solid, theme};
use labtether_ui_state::device_details::{LogLineRecord, ServiceRecord};
use labtether_ui_state::{
    DesktopState, DeviceAction, HubAction, LogLevelFilter, NodeRecord, PartContent, ServiceState,
    ServiceVerb, Target, service_state,
};

use super::device_lists::{Column, MENU_WIDTH, end_cell, headings};
use super::long_list::{Row, equal_rows};
use super::parts::{ActionMenu, on_click, one_line, row_dot, state_word};
use super::{PageView, Ui};
use crate::DesktopShell;

const STATE_WIDTH: f32 = 80.0;
/// "Log" and the menu.
const END_WIDTH: f32 = 84.0;

pub(super) fn list(count: usize, cx: &Context<DesktopShell>) -> PageView {
    let row: Row = |ui, index, cx| {
        let (view, node) = ui.state.open_view()?;
        let PartContent::Services(rows) = &view.content else {
            return None;
        };
        Some(service_row(ui, node, rows.shown_at(index)?, cx).into_any_element())
    };
    let columns = [Column::Text("State", STATE_WIDTH)];
    let headings = headings("Name", &columns, END_WIDTH);
    equal_rows("device-services", count, Some(headings), row, cx)
}

fn service_row(
    ui: &Ui,
    node: &NodeRecord,
    service: &ServiceRecord,
    cx: &Context<DesktopShell>,
) -> impl IntoElement {
    let state = service_state(service);
    let tone = match state {
        ServiceState::Failed => Tone::Bad,
        ServiceState::Changing => Tone::Warn,
        ServiceState::Running => Tone::Ok,
        ServiceState::Finished | ServiceState::Stopped => Tone::Neutral,
    };
    let name = &service.name;
    let change = |verb| {
        let device = Target::new(&*node.asset_id, ui.state.device_name(&node.asset_id));
        HubAction::Device(DeviceAction::Service {
            device,
            service: name.clone(),
            verb,
        })
    };
    let busy = [ServiceVerb::Start, ServiceVerb::Stop, ServiceVerb::Restart]
        .into_iter()
        .map(change)
        .find(|action| ui.state.is_pending(action));
    let is_up = matches!(state, ServiceState::Running | ServiceState::Finished);
    let menu = ActionMenu::new(ui, format!("service-{name}"), name, cx)
        .when(!is_up, |menu| menu.hub(change(ServiceVerb::Start)))
        .when(is_up || state == ServiceState::Changing, |menu| {
            menu.hub(change(ServiceVerb::Stop))
        })
        .when(is_up, |menu| menu.hub(change(ServiceVerb::Restart)))
        .build();
    let has_log =
        DesktopState::device_can(node, "service.logs") && ui.state.can_look_inside("logs:read");
    let log = has_log.then(|| {
        let name = name.clone();
        small(quiet_button(format!("service-log-{name}"), "Log")).on_click(on_click(
            cx,
            move |shell, _, cx| {
                let name = name.clone();
                shell.change_device_view(|view| view.show(|view| view.log_of = Some(name)), cx);
            },
        ))
    });
    let word = busy
        .as_ref()
        .map_or(state.label(), |action| action.busy_label());
    list_row(format!("device-service-row-{name}"))
        .child(row_dot(tone))
        .child(one_line(name.clone(), service.description.clone()))
        .child(state_word(tone, word).w(px(STATE_WIDTH)))
        .child(
            end_cell(END_WIDTH)
                .children(log)
                .child(end_cell(MENU_WIDTH).children(menu.filter(|_| busy.is_none()))),
        )
}

pub(super) const LOG_ROW: Row = |ui, index, _| {
    let (view, _) = ui.state.open_view()?;
    let PartContent::ServiceLog(rows) = &view.content else {
        return None;
    };
    Some(log_row(ui, index, rows.shown_at(index)?).into_any_element())
};

fn log_row(ui: &Ui, index: usize, line: &LogLineRecord) -> impl IntoElement {
    let tone = match () {
        () if LogLevelFilter::Error.matches(&line.level) => Tone::Bad,
        () if LogLevelFilter::Warn.matches(&line.level) => Tone::Warn,
        () => Tone::Neutral,
    };
    let time = crate::clock::unix_time(&line.timestamp);
    let color = match tone {
        Tone::Warn | Tone::Bad => tone.word(),
        Tone::Ok | Tone::Neutral => theme().text,
    };
    list_row(format!("service-log-row-{index}"))
        .items_start()
        .min_h(px(31.0))
        .py(px(5.0))
        .child(div().pt(px(5.0)).child(row_dot(tone)))
        .child(
            div()
                .flex_none()
                .w(px(108.0))
                .text_mono()
                .text_color(solid(theme().text3))
                .child(time.map_or_else(String::new, |time| ui.clock.log(time))),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_mono()
                .text_color(solid(color))
                .child(line.message.clone()),
        )
}
