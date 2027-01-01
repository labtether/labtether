//! Incidents, beside the alerts: which ones are open, and all about the chosen one.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    ButtonKind, TextStyles, Tone, button, clickable, detail_panel, empty_state, field_label,
    key_value, primary_button, secondary_button, segment, segments, small, solid, tall_row, theme,
    two_lines,
};
use labtether_ui_state::incidents::{
    IncidentAlert, IncidentDetails, IncidentEdit, IncidentEvent, IncidentFilter, IncidentRecord,
    IncidentRequest, IncidentsAnswer, is_resolved, severity_label,
};
use labtether_ui_state::{AlertSummary, ConnectionState, DeviceStatus};

use super::alerts::{is_roomy, problem};
use super::audit_words::actor;
use super::device_rows::problem_words;
use super::incident_words::{detail, event, standing};
use super::long_list::equal_rows;
use super::parts::{
    ActionMenu, DOT, close_panel, device_link, device_state, device_tone, no_rows, on_click,
    row_dot, row_end, state_word,
};
use super::{PageView, Ui};
use crate::DesktopShell;
use crate::keybindings::FORM_CONTEXT;

/// Whether the Alerts page shows incidents now.
pub(super) fn are_on_screen(ui: &Ui) -> bool {
    ui.state.incidents.on_screen && ui.state.can("incidents:read")
}

pub(super) fn may_change(ui: &Ui) -> bool {
    ui.state.can("incidents:write")
}

/// The toolbar of the Alerts page: alerts or incidents. Add the filters with `.child(...)`; they
/// go to the right.
pub(super) fn tabs(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let shown = are_on_screen(ui);
    let tab = |id: &'static str, label: &'static str, incidents: bool| {
        segment(id, label, shown == incidents).on_click(on_click(cx, move |shell, _, cx| {
            shell.show_incidents(incidents, cx);
        }))
    };
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .when(ui.state.can("incidents:read"), |bar| {
            bar.child(
                segments()
                    .child(tab("tab-alerts", "Alerts", false))
                    .child(tab("tab-incidents", "Incidents", true)),
            )
        })
}

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let incidents = &ui.state.incidents;
    let filter = *incidents.list.filter();
    let choice = |id: &'static str, label: &'static str, wanted: IncidentFilter| {
        segment(id, label, filter == wanted).on_click(on_click(cx, move |shell, _, cx| {
            shell.filter_incidents(wanted, cx);
        }))
    };
    let page = match incidents.list.shown_count() {
        0 => PageView::new(nothing(ui, cx)),
        count => equal_rows("incidents", count, None, row, cx),
    };
    let can_open = may_change(ui) && ui.state.has_loaded(ui.state.active_page);
    let page = if can_open {
        let new = primary_button("new-incident", "New incident");
        page.action(new.on_click(on_click(cx, |shell, window, cx| {
            shell.new_incident(None, window, cx);
        })))
    } else {
        page
    };
    let chosen = incidents.selected();
    page.toolbar(
        tabs(ui, cx).child(
            segments()
                .child(choice("active-incidents", "Active", IncidentFilter::Active))
                .child(choice(
                    "resolved-incidents",
                    "Resolved",
                    IncidentFilter::Resolved,
                )),
        ),
    )
    .panel(
        chosen.map(|it| it.id.clone()).unwrap_or_default(),
        chosen.map(|incident| details(ui, incident, cx)),
    )
}

fn nothing(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let words = match ui.state.incidents.answer {
        IncidentsAnswer::Here if ui.state.incidents.list.is_empty() => "No incidents",
        IncidentsAnswer::Here => match ui.state.incidents.list.filter() {
            IncidentFilter::Active => "No active incidents",
            IncidentFilter::Resolved => "No resolved incidents",
        },
        IncidentsAnswer::Waiting if ui.state.connection == ConnectionState::Connected => "Loading",
        IncidentsAnswer::Waiting => "Not connected",
        IncidentsAnswer::NotAllowed => "You do not have access to incidents",
        IncidentsAnswer::Failed => "Could not load the incidents",
    };
    no_rows(ui, || empty_state(words, ""), cx)
}

fn tone(incident: &IncidentRecord) -> Tone {
    match incident.severity.as_str() {
        _ if is_resolved(incident) => Tone::Neutral,
        "critical" | "high" => Tone::Bad,
        "medium" => Tone::Warn,
        _ => Tone::Neutral,
    }
}

fn row(ui: &Ui, index: usize, cx: &Context<DesktopShell>) -> Option<AnyElement> {
    let incident = ui.state.incidents.list.shown_at(index)?;
    let id = incident.id.clone();
    let selected = ui.state.incidents.selected_id() == Some(&id);
    // The details say it, too.
    let has_panel = ui.state.incidents.selected().is_some();
    let time = is_roomy(ui, has_panel).then(|| row_end(standing(ui, incident)));
    let tone = tone(incident);
    let about = div()
        .flex()
        .flex_row()
        .child(
            problem_words(tone)
                .flex_none()
                .child(severity_label(&incident.severity)),
        )
        .children(detail(ui, incident).map(|detail| {
            div()
                .min_w(px(0.0))
                .truncate()
                .child(format!("{DOT}{detail}"))
        }));
    let row = clickable(tall_row(format!("incident-row-{id}")), selected)
        .aria_label(incident.title.clone())
        .child(row_dot(tone))
        .child(two_lines(SharedString::from(incident.title.clone()), about))
        .children(time)
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.choose_incident(Some(id.clone()), cx);
        }));
    Some(row.into_any_element())
}

fn details(ui: &Ui, incident: &IncidentRecord, cx: &Context<DesktopShell>) -> Div {
    let owner = match incident.assignee.as_str() {
        "" => "Nobody".to_owned(),
        name => actor(ui.state, name),
    };
    let more = ui.state.incidents.details();
    detail_panel(incident.title.clone(), close_panel(cx))
        .debug_selector(|| "incident-detail".to_owned())
        .child(state_word(tone(incident), standing(ui, incident)))
        .when(!incident.summary.is_empty(), |panel| {
            panel.child(paragraph(&incident.summary))
        })
        .when(may_change(ui), |panel| {
            panel.child(controls(ui, incident, cx))
        })
        .child(
            div()
                .flex()
                .flex_col()
                .child(key_value("Severity", severity_label(&incident.severity)))
                .child(key_value("Taken by", owner)),
        )
        .children(devices(ui, incident, cx))
        .children(more.and_then(|more| alerts(ui, more)))
        .children(more.and_then(|more| review(ui, more, cx)))
        .child(match more {
            Some(more) => timeline(ui, more, cx),
            None => block("Timeline").child(div().text_meta().child("Loading")),
        })
}

fn paragraph(text: &str) -> Div {
    div()
        .text_body()
        .text_color(solid(theme().text2))
        .child(text.to_owned())
}

fn block(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(div().text_micro().child(title))
}

/// A button that changes the incident. It says what is going on until the Hub has answered.
fn change(
    ui: &Ui,
    id: &'static str,
    label: &'static str,
    busy: &'static str,
    kind: ButtonKind,
    edit: IncidentEdit,
    cx: &Context<DesktopShell>,
) -> Stateful<Div> {
    let sent = ui.state.incidents.sent.as_ref();
    let is_this = |request: &IncidentRequest| match request {
        IncidentRequest::Change { edit: sent, .. } => {
            (&sent.status, sent.assigned_to_me) == (&edit.status, edit.assigned_to_me)
        }
        _ => false,
    };
    match sent {
        Some((_, request)) if is_this(request) => small(button(id, busy, kind)).opacity(0.6),
        Some(_) => small(button(id, label, kind)).opacity(0.6),
        None => small(button(id, label, kind)).on_click(on_click(cx, move |shell, _, cx| {
            shell.change_incident(edit.clone(), cx);
        })),
    }
}

fn controls(ui: &Ui, incident: &IncidentRecord, cx: &Context<DesktopShell>) -> Div {
    let to = |status: &str| IncidentEdit {
        status: Some(status.to_owned()),
        ..IncidentEdit::default()
    };
    let assigned = |mine: bool| IncidentEdit {
        assigned_to_me: Some(mine),
        ..IncidentEdit::default()
    };
    let secondary = ButtonKind::Secondary;
    let row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0));
    let is_here = ui.state.incidents.details().is_some();
    let menu = ActionMenu::new(ui, "incident-menu", &incident.title, cx).when(is_here, |menu| {
        menu.item("Edit", |shell, window, cx| shell.edit_incident(window, cx))
    });
    if is_resolved(incident) {
        let reopen = to("open");
        return row
            .child(change(
                ui,
                "incident-reopen",
                "Reopen",
                "Reopening",
                secondary,
                reopen,
                cx,
            ))
            .child(div().flex_1())
            .children(menu.build());
    }
    let own = if incident.assigned_to_me {
        let edit = assigned(false);
        change(
            ui,
            "incident-release",
            "Give back",
            "Giving back",
            secondary,
            edit,
            cx,
        )
    } else {
        let label = if incident.assignee.is_empty() {
            "Take"
        } else {
            "Take over"
        };
        let edit = assigned(true);
        change(ui, "incident-take", label, "Taking", secondary, edit, cx)
    };
    let resolve = to("resolved");
    row.child(own)
        .child(change(
            ui,
            "incident-resolve",
            "Resolve",
            "Resolving",
            secondary,
            resolve,
            cx,
        ))
        .child(div().flex_1())
        .children(menu.build())
}

/// Every device with how it is now.
fn devices(ui: &Ui, incident: &IncidentRecord, cx: &Context<DesktopShell>) -> Option<Div> {
    if incident.device_ids.is_empty() {
        return None;
    }
    let lines = incident.device_ids.iter().map(|id| {
        let node = ui.state.node(id);
        let state = node.map_or_else(
            || state_word(Tone::Neutral, "Removed"),
            |node| {
                let tone = device_tone(DeviceStatus::parse(&node.status));
                state_word(tone, device_state(ui.clock, node))
            },
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w(px(0.0)).text_body().child(device_link(
                ui,
                format!("incident-device-{id}"),
                id,
                "",
                cx,
            )))
            .child(state)
    });
    Some(block("Devices").children(lines))
}

/// The alerts that go on, and below them how many are over.
fn alerts(ui: &Ui, incident: &IncidentDetails) -> Option<Div> {
    if incident.alerts.is_empty() {
        return None;
    }
    let line = |alert: &IncidentAlert| {
        let summary = AlertSummary {
            asset_id: alert.asset_id.clone(),
            asset_name: alert.asset_name.clone(),
            summary: alert.summary.clone(),
            active: true,
            acknowledged: false,
            updated_unix: alert.started_unix,
        };
        let (from, problem) = (ui.clock.short(alert.started_unix), problem(&summary));
        let (tone, words) = match (alert.resolved_unix, alert.severity.as_str()) {
            (Some(end), _) => {
                let end = ui.clock.short(end);
                (Tone::Neutral, format!("{problem}, {from} to {end}"))
            }
            (None, "info" | "warning") => (Tone::Warn, format!("{problem} since {from}")),
            (None, _) => (Tone::Bad, format!("{problem} since {from}")),
        };
        div()
            .flex()
            .flex_col()
            .child(div().text_body().truncate().child(alert.asset_name.clone()))
            .child(div().text_meta().child(problem_words(tone).child(words)))
    };
    const SHOWN: usize = 6;
    let is_active = |alert: &&IncidentAlert| alert.resolved_unix.is_none();
    let active = incident.alerts.iter().filter(is_active);
    let over = incident
        .alerts
        .iter()
        .rev()
        .filter(|alert| !is_active(alert));
    let mut in_order: Vec<&IncidentAlert> = active.chain(over).collect();
    let left = in_order.len().saturating_sub(SHOWN);
    in_order.truncate(SHOWN);
    Some(
        block("Alerts")
            .children(in_order.into_iter().map(line))
            .when(left > 0, |list| {
                list.child(div().text_meta().child(format!("{left} more")))
            }),
    )
}

/// What was learned. It can be written once the incident is over.
fn review(ui: &Ui, incident: &IncidentDetails, cx: &Context<DesktopShell>) -> Option<Div> {
    let texts = [
        ("Root cause", &incident.root_cause),
        ("Lessons learned", &incident.lessons_learned),
    ];
    let is_empty = incident.action_items.is_empty() && texts.iter().all(|(_, it)| it.is_empty());
    let may_write = may_change(ui) && is_resolved(&incident.incident);
    if is_empty && !may_write {
        return None;
    }
    let part = |title: &'static str, content: Div| {
        div()
            .flex()
            .flex_col()
            .child(div().text_meta().child(title))
            .child(content)
    };
    let [cause, lessons] = texts.map(|(title, text)| {
        (!text.is_empty()).then(|| part(title, div().text_body().child(text.clone())))
    });
    let items = incident.action_items.iter().map(|item| {
        div()
            .flex()
            .flex_row()
            .gap(px(6.0))
            .text_body()
            .child("\u{2022}")
            .child(div().flex_1().min_w(px(0.0)).child(item.clone()))
    });
    let follow_ups = (!incident.action_items.is_empty())
        .then(|| part("Follow-ups", div().flex().flex_col().children(items)));
    let write = may_write.then(|| {
        let label = if is_empty {
            "Write review"
        } else {
            "Edit review"
        };
        div().flex().child(
            small(secondary_button("incident-review", label))
                .on_click(on_click(cx, |shell, window, cx| {
                    shell.review_incident(window, cx)
                })),
        )
    });
    Some(
        block("Review")
            .children(cause)
            .children(follow_ups)
            .children(lessons)
            .children(write),
    )
}

/// The newest first, below the field for a note.
fn timeline(ui: &Ui, incident: &IncidentDetails, cx: &Context<DesktopShell>) -> Div {
    let line = |entry: &IncidentEvent| {
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.0))
            .child(
                div()
                    .flex_none()
                    .w(px(76.0))
                    .text_meta()
                    .child(ui.clock.short(entry.unix)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_meta()
                    .text_color(solid(theme().text))
                    .child(event(ui.state, entry)),
            )
    };
    let note = may_change(ui).then(|| {
        let is_sent = matches!(
            &ui.state.incidents.sent,
            Some((_, IncidentRequest::Note { .. }))
        );
        let field = div()
            .flex_1()
            .min_w(px(0.0))
            .child(ui.inputs.incident_note.clone());
        let add = secondary_button("incident-add-note", "Add");
        let add = if is_sent {
            add
        } else {
            add.on_click(on_click(cx, |shell, _, cx| shell.send_note(cx)))
        };
        let line = div().flex().flex_row().gap(px(8.0)).child(field).child(add);
        div()
            .key_context(FORM_CONTEXT)
            .child(field_label("Note", line))
            .when(is_sent, |field| field.opacity(0.6))
    });
    block("Timeline")
        .children(note)
        .children(incident.timeline.iter().rev().map(line))
        .when(incident.timeline_cut, |list| {
            list.child(div().text_meta().child("Older entries are not shown"))
        })
}
