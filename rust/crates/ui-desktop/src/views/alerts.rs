//! Alerts: what is open, and the button that says "I have seen it".

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{
    ButtonKind, Icon, Tone, empty_state, icon_tile, segment, segments, solid, tall_row, theme,
    two_lines,
};
use labtether_ui_state::{
    AlertFilter, AlertRecord, AlertSummary, DeviceStatus, HubAction, Measurement, Target,
    title_case,
};

use super::device_rows::{device_icon, problem_words};
use super::frame::PANEL_WIDTH;
use super::long_list::equal_rows;
use super::parts::{
    ActionMenu, DOT, device_link_in_row, device_tone, hub_button, no_rows, on_click, silence_item,
};
use super::{PageView, Ui, alert_rules, incidents};
use crate::DesktopShell;

/// In a list that is narrower than this, buttons and times beside the words leave no room for
/// the words.
const ROOMY: f32 = 460.0;

/// Whether the list beside the open panel has room for more than names and problems.
pub(super) fn is_roomy(ui: &Ui, has_panel: bool) -> bool {
    let panel = if has_panel { PANEL_WIDTH } else { 0.0 };
    ui.page_width - panel >= ROOMY
}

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
    let about = (target.clone(), problem(alert));
    let acknowledge = HubAction::AcknowledgeAlert(target.clone());
    let has_button = is_roomy(ui, ui.state.automation.show_alert_rules);
    let menu = menu.when(!alert.acknowledged && !has_button, |menu| {
        menu.hub(acknowledge.clone())
    });
    let menu = silence_item(menu, target)
        .when(incidents::may_change(ui), |menu| {
            menu.item("New incident", move |shell, window, cx| {
                shell.new_incident(Some(about.clone()), window, cx);
            })
        })
        .build();
    let button = (!alert.acknowledged && has_button)
        .then(|| {
            hub_button(
                ui,
                format!("ack-alert-{id}"),
                acknowledge,
                ButtonKind::Secondary,
                cx,
            )
        })
        .flatten();
    let row = alert_row(ui, &format!("alert-row-{id}"), alert, Some(name))
        .children(button)
        .children(menu);
    Some(row.into_any_element())
}

/// The device, and what is wrong with it since when. `name` replaces the plain device name.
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
    let name = name.unwrap_or_else(|| SharedString::from(device_of(ui, alert)).into_any_element());
    let started = alert.started_unix.unwrap_or(alert.updated_unix);
    let since = (started > 0).then(|| format!("since {}", ui.clock.short(started)));
    // Without the room, what was done about it gives way first, then the problem, never its time.
    let words = problem_words(tone)
        .flex()
        .flex_row()
        .gap(px(4.0))
        .min_w(px(0.0))
        .overflow_hidden()
        .child(div().min_w(px(0.0)).truncate().child(problem(alert)))
        .children(since.map(|since| div().flex_none().child(since)));
    let handled = handled(ui, alert).map(|handled| {
        div()
            .min_w(px(0.0))
            .flex_shrink(1000.0)
            .truncate()
            .text_color(solid(theme().text3))
            .child(handled)
    });
    tall_row(id.to_owned())
        .child(icon_tile(
            node.map_or(Icon::Alerts, device_icon),
            32.0,
            tone,
        ))
        .child(two_lines(
            name,
            div().flex().flex_row().child(words).children(handled),
        ))
}

/// What somebody did about the alert: " · Acknowledged 21:38 · Silenced until 23:30".
fn handled(ui: &Ui, alert: &AlertRecord) -> Option<String> {
    let seen = alert.acknowledged.then(|| {
        let time = alert.acknowledged_unix.unwrap_or(alert.updated_unix);
        match time {
            1.. => format!("{DOT}Acknowledged {}", ui.clock.short(time)),
            _ => format!("{DOT}Acknowledged"),
        }
    });
    let silence = ui
        .state
        .infra
        .silence_of(&alert.asset_id, ui.clock.now_unix());
    let silence = match silence {
        Some(silence) => Some(format!(
            "{DOT}Silenced until {}",
            ui.clock.short(silence.ends_unix)
        )),
        // By a silence of its group.
        None => alert.silenced.then(|| format!("{DOT}Silenced")),
    };
    let words: String = seen.into_iter().chain(silence).collect();
    (!words.is_empty()).then_some(words)
}

/// The problem, for words that also say since when. The text of a rule has its wait and its name
/// behind the limit, such as "CPU above 90% for 5 minutes (CPU high)".
pub(super) fn problem(alert: &AlertSummary) -> String {
    let text = alert_text(alert);
    let is_from_rule = Measurement::ALL
        .into_iter()
        .any(|it| text.split(' ').next() == Some(it.label()));
    let end = [" for ", " ("]
        .into_iter()
        .filter_map(|mark| text.find(mark))
        .min()
        .filter(|_| is_from_rule);
    text[..end.unwrap_or(text.len())].to_owned()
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
