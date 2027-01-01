//! Recordings of sessions, beside the events of the audit log.

use gpui::{
    AnyElement, App, Context, Div, Entity, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::recordings::RecordingRecord;
use labtether_ui_kit::{
    Icon, TextStyles, Tone, clickable, empty_state, field_label, icon_tile, quiet_link,
    secondary_button, segment, segments, small, tall_row, two_lines,
};
use labtether_ui_state::forms::{Form, RecordingForm, size_label};
use labtether_ui_state::{HubAction, Target};

use super::heading::heading;
use super::long_list::equal_rows;
use super::parts::{ActionMenu, form_button, no_rows, on_click, row_end};
use super::recording_words::{detail, standing, title};
use super::{PageView, Ui, forms};
use crate::DesktopShell;
use crate::recording_player::RecordingPlayer;

const READ: &str = "recordings:read";

/// Whether the Audit Log page shows recordings now.
pub(super) fn are_on_screen(ui: &Ui) -> bool {
    ui.state.admin.recordings_on_screen && ui.state.can(READ)
}

/// The toolbar of the Audit Log page: events or recordings. Add more with `.child(...)`.
pub(super) fn tabs(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let shown = are_on_screen(ui);
    let tab = |id: &'static str, label: &'static str, recordings: bool| {
        segment(id, label, shown == recordings).on_click(on_click(cx, move |shell, _, cx| {
            shell.show_recordings(recordings, cx);
        }))
    };
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .when(ui.state.can(READ), |bar| {
            bar.child(
                segments()
                    .child(tab("tab-events", "Events", false))
                    .child(tab("tab-recordings", "Recordings", true)),
            )
        })
}

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    if let Some(player) = ui.player {
        return open_player(ui, player, cx);
    }
    let list = ui.state.admin.recordings.as_ref();
    let page = match list.map_or(0, |list| list.recordings.len()) {
        0 => PageView::new(no_rows(ui, || nothing(ui, cx), cx)),
        count => equal_rows("recordings", count, None, row, cx),
    };
    let Some(list) = list else {
        return page.toolbar(tabs(ui, cx));
    };
    let settings = list.settings;
    let page = if ui.state.can("settings:write") {
        page.action(form_button(
            secondary_button("recording-settings", "Recording settings"),
            move || Form::Recording(RecordingForm::new(settings)),
            cx,
        ))
    } else {
        page
    };
    page.toolbar(tabs(ui, cx).child(div().text_meta().child(standing(list))))
}

/// "Recordings > Terminal on nas01", and the player in place of the list.
fn open_player(ui: &Ui, player: &Entity<RecordingPlayer>, cx: &Context<DesktopShell>) -> PageView {
    let app: &App = cx;
    let recording = player.read(app).recording();
    let back =
        quiet_link("close-player", "Recordings").on_click(on_click(cx, |shell, window, cx| {
            shell.close_player(window, cx);
        }));
    let picture = icon_tile(kind_icon(recording), 32.0, Tone::Neutral);
    let started = ui.clock.short(recording.started_unix);
    let title = heading(
        back,
        Some(picture),
        title(recording),
        Some((Tone::Neutral, started)),
    );
    let mut page = PageView::filling(player.clone());
    page.heading = Some(title);
    page.is_wide = true;
    page
}

fn kind_icon(recording: &RecordingRecord) -> Icon {
    if recording.kind == "terminal" {
        Icon::Terminal
    } else {
        Icon::RemoteView
    }
}

fn nothing(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    if ui.state.admin.recordings.is_some() {
        return empty_state("No recordings", "");
    }
    let retry = small(secondary_button("recordings-retry", "Retry"))
        .on_click(on_click(cx, |shell, _, cx| shell.refresh(cx)));
    empty_state("Could not load the recordings", "").child(retry)
}

fn row(ui: &Ui, index: usize, cx: &Context<DesktopShell>) -> Option<AnyElement> {
    let recordings = &ui.state.admin.recordings.as_ref()?.recordings;
    let recording = recordings.get(index)?;
    let id = recording.id.as_str();
    let goes_on = recording.end.is_empty();
    let time = if goes_on {
        ui.clock.since("Recording", Some(recording.started_unix))
    } else {
        ui.clock.short(recording.started_unix)
    };
    let name = title(recording);
    // The Hub keeps one that goes on.
    let menu = ActionMenu::new(ui, format!("recording-menu-{id}"), &name, cx)
        .when(!goes_on, |menu| menu.hub(delete(recording)))
        .build();
    let chosen = recording.clone();
    let row = clickable(tall_row(format!("recording-row-{id}")), false)
        .aria_label(name.clone())
        .child(icon_tile(kind_icon(recording), 32.0, Tone::Neutral))
        .child(two_lines(
            SharedString::from(name),
            detail(ui.state, recording),
        ))
        .child(row_end(time))
        .children(menu)
        .on_click(on_click(cx, move |shell, window, cx| {
            shell.play_recording(chosen.clone(), window, cx);
        }));
    Some(row.into_any_element())
}

fn delete(recording: &RecordingRecord) -> HubAction {
    let name = format!("the recording of {}", recording.asset_name);
    HubAction::DeleteRecording(Target::new(&*recording.id, name))
}

/// The content of the settings form.
pub(super) fn settings(form: &RecordingForm, cx: &Context<DesktopShell>) -> Div {
    let wanted = form.wanted;
    let switch = [("Off", false), ("On", true)].map(|(label, on)| {
        let id = format!("recording-{}", label.to_lowercase());
        choice(
            id,
            label.to_owned(),
            wanted.enabled == on,
            cx,
            move |form| {
                form.wanted.enabled = on;
            },
        )
    });
    let days = form.days().into_iter().map(|days| {
        let id = format!("recording-days-{days}");
        let label = match days {
            1 => "1 day".to_owned(),
            days => format!("{days} days"),
        };
        choice(id, label, wanted.keep_days == days, cx, move |form| {
            form.wanted.keep_days = days;
        })
    });
    let sizes = form.sizes_mb().into_iter().map(|size| {
        let id = format!("recording-size-{size}");
        let chosen = wanted.max_size_mb == size;
        choice(id, size_label(size), chosen, cx, move |form| {
            form.wanted.max_size_mb = size;
        })
    });
    let what = "Records what new terminals and remote screens show, passwords on the screen \
                included. What people type is not recorded. They see that they are recorded.";
    let line = |name: &'static str, options: Div| field_label(name, div().flex().child(options));
    forms::column()
        .child(
            line("Record sessions", segments().children(switch))
                .gap(px(8.0))
                .child(forms::meaning(what)),
        )
        .child(line("Delete after", segments().children(days)))
        .child(line("Room for all recordings", segments().children(sizes)))
}

fn choice(
    id: String,
    label: String,
    chosen: bool,
    cx: &Context<DesktopShell>,
    choose: impl Fn(&mut RecordingForm) + 'static,
) -> impl IntoElement {
    segment(id, label, chosen).on_click(on_click(cx, move |shell, _, cx| {
        let change = |form: &mut Form| {
            if let Form::Recording(form) = form {
                choose(form);
            }
        };
        shell.change_form(change, cx);
    }))
}
