//! Where the Hub sends alerts, and the messages it sent.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Stateful, Styled, Window,
    div, px, uniform_list,
};
use labtether_ui_kit::{
    TextStyles, Tone, empty_state, secondary_button, section, section_title, sheet, small, solid,
    tall_row, theme, two_lines,
};
use labtether_ui_state::forms::Form;
use labtether_ui_state::{
    AlertLevel, ChannelKind, ChannelRecord, DeliveryRecord, DesktopState, HubAction, Notifications,
    Page, Target, hub_address,
};

use super::Ui;
use super::channel_form::kind_name;
use super::parts::{ActionMenu, DOT, form_button, row_end, state_word};
use crate::DesktopShell;
use crate::clock::Clock;

const ROW: f32 = 48.0;
/// The history scrolls by itself, so that it does not push the rest of the page away. Half a row
/// shows that it goes on.
const ROWS_IN_SIGHT: f32 = 6.5;
/// With more names than this, a row says how many there are.
const MOST_NAMES: usize = 3;

/// Nothing until the Hub has sent its channels, or when this person may not see them.
pub(super) fn sections(ui: &Ui, cx: &Context<DesktopShell>) -> Vec<Div> {
    let is_closed = ui.state.closed_pages.contains(&Page::Settings);
    let Some(hub) = ui.state.channels.as_ref().filter(|_| !is_closed) else {
        return Vec::new();
    };
    let may_change = ui.state.can("notifications:write");
    let add = may_change.then(|| {
        let form = || Form::Channel(Box::default());
        form_button(
            small(secondary_button("add-channel", "Add channel")),
            form,
            cx,
        )
    });
    let list = if hub.channels.is_empty() {
        sheet().child(empty_state("No channels yet", ""))
    } else {
        sheet().children(hub.channels.iter().map(|channel| row(ui, hub, channel, cx)))
    };
    let title = section_title("Notification channels").children(add);
    let mut sections = vec![section(title, list)];
    if !hub.deliveries.is_empty() {
        sections.push(section(section_title("Messages"), history(hub, cx)));
    }
    sections
}

fn row(
    ui: &Ui,
    hub: &Notifications,
    channel: &ChannelRecord,
    cx: &Context<DesktopShell>,
) -> Stateful<Div> {
    let id = &channel.id;
    let target = Target::new(&**id, &*channel.name);
    let problem = channel.problem.as_ref().filter(|_| channel.enabled);
    let state = match (problem, channel.last_sent_unix) {
        _ if !channel.enabled => Some(row_end("Off")),
        (Some(problem), _) => {
            let since = ui.clock.since("Failing", Some(problem.since_unix));
            Some(state_word(Tone::Bad, since))
        }
        (None, Some(sent)) => Some(row_end(format!("Sent {}", ui.clock.short(sent)))),
        (None, None) => None,
    };
    let why = problem.map(|problem| {
        let next = problem.next_try_unix;
        let next = next.map(|next| format!(" Next try {}.", ui.clock.short(next)));
        format!("{}{}", problem.error, next.unwrap_or_default())
    });
    let may_change = ui.state.can("notifications:write");
    let edited = channel.clone();
    let menu = ActionMenu::new(ui, format!("channel-menu-{id}"), &channel.name, cx)
        .when(may_change, |menu| {
            menu.item("Edit", move |shell, window, cx| {
                shell.edit_channel(&edited, window, cx);
            })
        })
        .hub(HubAction::TestChannel(target.clone()))
        .hub(HubAction::SetChannelEnabled(
            target.clone(),
            !channel.enabled,
        ))
        .hub(HubAction::DeleteChannel(target));
    let name = SharedString::from(channel.name.clone());
    let words = match why {
        // All of it, because this is the only place that says why.
        Some(why) => div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .py(px(4.0))
            .child(div().text_name().truncate().child(name))
            .child(
                div()
                    .text_meta()
                    .text_color(solid(theme().bad_text))
                    .child(why),
            ),
        None => two_lines(name, detail(ui.state, hub, channel)),
    };
    tall_row(format!("channel-row-{id}"))
        .child(words)
        .children(state)
        .children(menu.build())
}

/// "Email, alice@example.com · Critical alerts · nas01, Storage".
fn detail(state: &DesktopState, hub: &Notifications, channel: &ChannelRecord) -> String {
    let settings = &channel.settings;
    let to = match channel.kind {
        ChannelKind::Email => settings.to.join(", "),
        ChannelKind::Ntfy => format!("{}/{}", hub_address(&settings.server), settings.topic),
        ChannelKind::Gotify => hub_address(&settings.server).to_owned(),
        ChannelKind::Slack => settings.server.clone(),
        ChannelKind::Phone => match hub.phones {
            0 => "none signed up".to_owned(),
            1 => "1 signed up".to_owned(),
            count => format!("{count} signed up"),
        },
    };
    let level = match channel.level {
        AlertLevel::All => "All alerts",
        AlertLevel::Warning => "Warnings and critical alerts",
        AlertLevel::Critical => "Critical alerts",
    };
    let mut parts = vec![
        format!("{}, {to}", kind_name(channel.kind)),
        level.to_owned(),
    ];
    parts.extend(target_names(state, &channel.group_ids, &channel.device_ids));
    parts.join(DOT)
}

/// "Storage, nas01", or how many there are. `None` for every device.
pub(super) fn target_names(
    state: &DesktopState,
    group_ids: &[String],
    device_ids: &[String],
) -> Option<String> {
    let groups = group_ids.iter().map(|id| {
        let mut groups = state.infra.groups.iter();
        let group = groups.find(|group| group.id == *id);
        group.map_or("a deleted group", |group| &*group.name)
    });
    let devices = device_ids.iter().map(|id| {
        let node = state.node(id);
        node.map_or("a removed device", |_| state.device_name(id))
    });
    let names: Vec<&str> = groups.chain(devices).collect();
    match names.len() {
        0 => None,
        1..=MOST_NAMES => Some(names.join(", ")),
        count => Some(format!("{count} devices and groups")),
    }
}

fn history(hub: &Notifications, cx: &Context<DesktopShell>) -> Div {
    let count = hub.deliveries.len();
    let build = |shell: &mut DesktopShell,
                 range: Range<usize>,
                 _: &mut Window,
                 _: &mut Context<DesktopShell>| {
        let clock = Clock::system();
        let Some(hub) = &shell.state().channels else {
            return Vec::new();
        };
        let sent = hub.deliveries.get(range).unwrap_or_default();
        sent.iter()
            .map(|message| message_row(hub, message, &clock))
            .collect::<Vec<_>>()
    };
    sheet().child(
        uniform_list("sent-messages", count, cx.processor(build))
            .h(px(ROW * ROWS_IN_SIGHT.min(count as f32)))
            .w_full(),
    )
}

fn message_row(hub: &Notifications, message: &DeliveryRecord, clock: &Clock) -> AnyElement {
    let mut channels = hub.channels.iter();
    let channel = channels.find(|channel| channel.id == message.channel_id);
    let mut detail: Vec<&str> = Vec::new();
    detail.extend(channel.map(|channel| &*channel.name));
    detail.extend(message.error.as_deref());
    let time = |unix| clock.short(unix);
    let state = match message.status.as_str() {
        "sent" => row_end(format!("Sent {}", time(message.updated_unix))),
        "failed" => state_word(Tone::Bad, format!("Failed {}", time(message.updated_unix))),
        _ => match message.next_try_unix {
            Some(next) => state_word(Tone::Warn, format!("Next try {}", time(next))),
            None => row_end("Waiting"),
        },
    };
    tall_row(format!("message-{}", message.id))
        .w_full()
        .child(two_lines(message.message.clone(), detail.join(DOT)))
        .child(state)
        .into_any_element()
}
