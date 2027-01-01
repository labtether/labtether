//! Alerts: what is open, and the button that says "I have seen it".

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled,
};
use labtether_ui_kit::{
    ButtonKind, Icon, Tone, empty_state, icon_tile, segment, segments, tall_row, two_lines,
};
use labtether_ui_state::{
    AlertFilter, AlertRecord, AlertSummary, DeviceStatus, HubAction, Target, title_case,
};

use super::device_rows::{device_icon, problem_words};
use super::long_list::equal_rows;
use super::parts::{
    ActionMenu, device_link_in_row, device_tone, hub_button, no_rows, on_click, row_end,
    silence_item, silenced,
};
use super::{PageView, Ui, alert_rules, incidents};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    if incidents::are_on_screen(ui) {
        return incidents::render(ui, cx);
    }
    let state = ui.state;
    let handled = state
        .alerts
        .iter()
        .any(|alert| alert.active && alert.acknowledged);
    let empty = || {
        if handled {
            empty_state("No open alerts", "")
        } else {
            empty_state("No alerts", "")
        }
    };
    let choice = |id: &'static str, label: &'static str, filter: AlertFilter| {
        segment(id, label, *state.alerts.filter() == filter).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.alerts.set_filter(filter);
                cx.notify();
            },
        ))
    };
    let page = match state.alerts.shown_count() {
        0 => PageView::new(no_rows(ui, empty, cx)),
        count => equal_rows("alerts", count, None, listed_alert, cx),
    };
    let page = page.toolbar(
        incidents::tabs(ui, cx).child(
            segments()
                .child(choice("open-alerts", "Open", AlertFilter::Open))
                .child(choice(
                    "toggle-acknowledged-alerts",
                    "With acknowledged",
                    AlertFilter::WithAcknowledged,
                )),
        ),
    );
    alert_rules::beside(page, ui, cx)
}

/// A row of the Alerts page: with a link to the device, and Acknowledge while it is open.
fn listed_alert(ui: &Ui, index: usize, cx: &Context<DesktopShell>) -> Option<AnyElement> {
    let alert = ui.state.alerts.shown_at(index)?;
    let id = alert.asset_id.as_str();
    let name = device_link_in_row(ui, format!("alert-device-{id}"), id, &alert.asset_name, cx);
    let target = Target::new(id, device_of(ui, alert));
    let menu = ActionMenu::new(ui, format!("alert-menu-{id}"), &target.name, cx);
    let about = (target.clone(), alert_text(alert));
    let menu = silence_item(menu, target.clone())
        .when(incidents::may_change(ui), |menu| {
            menu.item("New incident", move |shell, window, cx| {
                shell.new_incident(Some(about.clone()), window, cx);
            })
        })
        .build();
    let acknowledge = (!alert.acknowledged)
        .then(|| {
            hub_button(
                ui,
                format!("ack-alert-{id}"),
                HubAction::AcknowledgeAlert(target),
                ButtonKind::Secondary,
                cx,
            )
        })
        .flatten();
    let row = alert_row(ui, &format!("alert-row-{id}"), alert, Some(name))
        .children(silenced(ui, id).map(row_end))
        .children(acknowledge)
        .children(menu);
    Some(row.into_any_element())
}

/// The device, what is wrong with it, and when. `name` replaces the plain device name.
pub(super) fn alert_row(
    ui: &Ui,
    id: &str,
    alert: &AlertRecord,
    name: Option<AnyElement>,
) -> Stateful<Div> {
    let node = ui.state.node(&alert.asset_id);
    let tone = match alert.severity.as_str() {
        _ if alert.acknowledged => Tone::Neutral,
        "info" | "warning" => Tone::Warn,
        "critical" => Tone::Bad,
        _ => node
            .map(|node| device_tone(DeviceStatus::parse(&node.status)))
            .filter(|tone| *tone == Tone::Warn)
            .unwrap_or(Tone::Bad),
    };
    let time = ui.clock.short(alert.updated_unix);
    let when = match (alert.updated_unix > 0, alert.acknowledged) {
        (false, true) => "Acknowledged".to_owned(),
        (false, false) => String::new(),
        (true, true) => format!("Acknowledged {time}"),
        (true, false) => time,
    };
    let name = name.unwrap_or_else(|| SharedString::from(device_of(ui, alert)).into_any_element());
    tall_row(id.to_owned())
        .child(icon_tile(
            node.map_or(Icon::Alerts, device_icon),
            32.0,
            tone,
        ))
        .child(two_lines(
            name,
            problem_words(tone).truncate().child(alert_text(alert)),
        ))
        .child(row_end(when))
}

fn device_of(ui: &Ui, alert: &AlertSummary) -> String {
    match alert.asset_name.trim() {
        "" => ui.state.device_name(&alert.asset_id).to_owned(),
        name => name.to_owned(),
    }
}

/// What is wrong, without the device name that already stands above it.
pub(super) fn alert_text(alert: &AlertSummary) -> String {
    let text = alert.summary.trim();
    let rest = [&alert.asset_name, &alert.asset_id]
        .into_iter()
        .filter(|name| !name.trim().is_empty())
        .find_map(|name| text.strip_prefix(name.trim()))
        .and_then(|rest| rest.strip_prefix([':', ' ']))
        .map_or(text, |rest| {
            rest.trim_start().trim_start_matches("is ").trim()
        });
    if rest.starts_with("missed heartbeats") {
        // The Hub adds the seconds at the time of the alert, which are wrong a moment later.
        return "No heartbeat".to_owned();
    }
    let rest = rest.strip_prefix("reported status ").unwrap_or(rest);
    title_case(if rest.is_empty() { text } else { rest })
}
