//! The versions of the agents: a part of Settings, and a line in the panel of a device.

use gpui::{Context, Div, ParentElement, Styled, div, px};
use labtether_ui_kit::{
    ButtonKind, TextStyles, Tone, key_value, note, section, section_title, sheet, solid,
};
use labtether_ui_state::agent_updates::{
    AgentState, agent_of, agent_state, by_version, run_words, stop_update, update_all, update_one,
    updated_elsewhere,
};
use labtether_ui_state::{AgentUpdates, HubAction, Target};

use super::Ui;
use super::parts::{DOT, hub_button, moment};
use crate::DesktopShell;

/// "Agent updates" in Settings, once the Hub has answered.
pub(super) fn settings_section(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let updates = ui.state.admin.agent_updates.as_ref()?;
    let update = update_all(updates)
        .and_then(|action| hub_button(ui, "update-agents", action, ButtonKind::Primary, cx));
    let facts = sheet()
        .px(px(16.0))
        .py(px(10.0))
        .child(key_value("Release", release(ui, updates, cx)))
        .children(automatic(ui, updates, cx).map(|words| key_value("Automatic", words)))
        .children(run_words(updates).map(|words| {
            let running = updates.run.as_ref().is_some_and(|run| run.is_running());
            let label = if running { "Now" } else { "Last update" };
            let ended = updates.run.as_ref().and_then(|run| run.finished_unix);
            let when = ended.map(|unix| format!("{DOT}{}", moment(ui, unix)));
            let summary = format!("{}{}", words.summary, when.unwrap_or_default());
            let notes = words.notes.into_iter().map(note_line);
            let problems = words.problems.into_iter().map(problem);
            let words = lines().child(summary).children(notes).children(problems);
            let stop = stop_update(updates).and_then(|action| {
                hub_button(ui, "stop-agent-update", action, ButtonKind::Secondary, cx)
            });
            key_value(label, with_button(words, stop))
        }));
    let versions = by_version(updates).into_iter();
    let versions: Vec<Div> = versions
        .map(|group| group_lines(group.label, group.devices))
        .collect();
    let elsewhere = updated_elsewhere(updates).into_iter();
    let elsewhere: Vec<Div> = elsewhere
        .map(|group| group_lines(group.devices, group.label))
        .collect();
    let facts = facts
        .children(groups("Versions", versions))
        .children(groups("By hand", elsewhere));
    let facts = if updates.devices.is_empty() {
        facts.child(note("No agent has checked in since the Hub started.").px(px(0.0)))
    } else {
        facts
    };
    Some(section(
        section_title("Agent updates").children(update),
        facts,
    ))
}

fn groups(label: &'static str, groups: Vec<Div>) -> Option<Div> {
    (!groups.is_empty()).then(|| key_value(label, lines().gap(px(8.0)).children(groups)))
}

fn group_lines(name: String, detail: String) -> Div {
    div()
        .flex()
        .flex_col()
        .whitespace_normal()
        .child(name)
        .child(div().text_meta().child(detail))
}

fn lines() -> Div {
    div().flex().flex_col().gap(px(4.0)).whitespace_normal()
}

fn note_line(text: String) -> Div {
    div().text_meta().child(text)
}

fn problem(text: String) -> Div {
    div().text_color(solid(Tone::Bad.word())).child(text)
}

fn with_button(words: Div, button: Option<impl gpui::IntoElement>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.0))
        .child(words.flex_1().min_w(px(0.0)))
        .children(button.map(|button| div().mt(px(-4.0)).child(button)))
}

fn release(ui: &Ui, updates: &AgentUpdates, cx: &Context<DesktopShell>) -> Div {
    let release = &updates.release;
    let words = match &release.problem {
        _ if release.checking => lines().child("Checking"),
        _ if release.ready => lines().child(release.version.clone()),
        Some(text) if !release.can_check => lines()
            .child("Updates are off")
            .child(div().text_meta().child(text.clone())),
        Some(text) => {
            let checked = release.checked_unix.map(|unix| moment(ui, unix));
            let checked = checked.map(|when| div().text_meta().child(format!("Checked {when}")));
            lines()
                .child(format!("{}, not downloaded yet", release.version))
                .child(div().text_meta().child(text.clone()))
                .children(checked)
        }
        None => lines().child("Not checked yet"),
    };
    let check = HubAction::CheckAgentRelease(Target::new("agent-release", "the agent release"));
    let check = (release.can_check && !release.ready && !release.checking)
        .then(|| hub_button(ui, "check-agent-release", check, ButtonKind::Secondary, cx));
    with_button(words, check.flatten())
}

/// Nothing on a Hub that can never have a release.
fn automatic(ui: &Ui, updates: &AgentUpdates, cx: &Context<DesktopShell>) -> Option<Div> {
    if !updates.release.can_check {
        return None;
    }
    let words = lines()
        .child(if updates.automatic { "On" } else { "Off" })
        .children(updates.automatic_stopped.clone().map(problem));
    let target = Target::new("agent-automatic", "Automatic updates");
    let change = HubAction::SetAutomaticAgentUpdates(target, !updates.automatic);
    let button = hub_button(ui, "agent-automatic", change, ButtonKind::Secondary, cx);
    Some(with_button(words, button))
}

/// The version and what can be done about it, for the panel of a device.
pub(super) fn device_rows(ui: &Ui, asset_id: &str, cx: &Context<DesktopShell>) -> Vec<Div> {
    let Some(updates) = &ui.state.admin.agent_updates else {
        return Vec::new();
    };
    let Some(device) = agent_of(updates, asset_id) else {
        return Vec::new();
    };
    let newer = format!("{} is available", updates.release.version);
    let detail = match agent_state(updates, device) {
        AgentState::Current => None,
        AgentState::Available => Some(newer),
        AgentState::Waiting => Some(format!("Waiting for {}", updates.release.version)),
        AgentState::Updating(waits) => {
            let text = format!("Updating to {}. {waits}", updates.release.version);
            Some(text.trim_end().trim_end_matches('.').to_owned())
        }
        AgentState::Blocked(why) => Some(format!("{newer}. {why}")),
    };
    let button = update_one(updates, device).and_then(|action| {
        hub_button(ui, "device-update-agent", action, ButtonKind::Secondary, cx)
    });
    let words = lines()
        .child(with_button(div().child(device.version.clone()), button))
        .children(detail.map(note_line));
    let mut rows = vec![key_value("Agent", words)];
    rows.extend(device.last.as_ref().map(|last| {
        let text = last.message.clone();
        let text = if last.ok {
            div().child(text)
        } else {
            problem(text)
        };
        let when = note_line(moment(ui, last.at_unix));
        key_value("Last update", lines().child(text).child(when))
    }));
    rows
}
