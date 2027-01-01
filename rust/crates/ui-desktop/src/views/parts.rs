//! Parts that several pages share: status in words, links to devices, Hub actions and what a
//! list says when it has no rows.

use gpui::{
    AnyElement, ClickEvent, Context, Div, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};
use labtether_ui_kit::{
    ButtonKind, Icon, RowMenu, TextStyles, Tone, button, empty_state, icon_button, link, note,
    primary_button, quiet_link, secondary_button, sheet, small, solid, status_dot,
};
use labtether_ui_state::forms::{Form, SILENCE_HOURS, SilenceSubject};
use labtether_ui_state::{
    ConnectionState, ContainerStatus, DesktopState, DeviceStatus, HealthStatus, HubAction,
    HubFailure, NodeSummary, Target,
};

use super::Ui;
use super::connected_devices::is_connected;
use crate::{Clock, DesktopShell};

pub(super) const DOT: &str = " \u{b7} ";

/// A click handler on the shell.
pub(super) fn on_click(
    cx: &Context<DesktopShell>,
    run: impl Fn(&mut DesktopShell, &mut Window, &mut Context<DesktopShell>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |shell, _: &ClickEvent, window, cx| run(shell, window, cx))
}

pub(super) const fn device_tone(status: DeviceStatus) -> Tone {
    match status {
        DeviceStatus::Online => Tone::Ok,
        DeviceStatus::Degraded => Tone::Warn,
        DeviceStatus::Offline => Tone::Bad,
        // A guest that a person stopped is not a fault.
        DeviceStatus::Unknown | DeviceStatus::Stopped => Tone::Neutral,
    }
}

pub(super) const fn health_tone(status: HealthStatus) -> Tone {
    match status {
        HealthStatus::Up => Tone::Ok,
        HealthStatus::Degraded => Tone::Warn,
        HealthStatus::Down => Tone::Bad,
        HealthStatus::Unknown | HealthStatus::Off => Tone::Neutral,
    }
}

pub(super) const fn container_tone(status: ContainerStatus) -> Tone {
    match status {
        ContainerStatus::Running => Tone::Ok,
        ContainerStatus::Restarting | ContainerStatus::Paused => Tone::Warn,
        // A container that a person stopped is not a fault.
        ContainerStatus::Stopped | ContainerStatus::Unknown => Tone::Neutral,
    }
}

/// "2 min ago" while the Hub answers. After that it would go stale, so it is the time itself.
pub(super) fn moment(ui: &Ui, unix: i64) -> String {
    if ui.state.connection == ConnectionState::Connected {
        ui.clock.ago(unix)
    } else {
        ui.clock.short(unix)
    }
}

/// The dot at the start of a row. Only warnings and faults get one, so they stand out; the
/// space stays, so names line up. A word next to it always says the same.
pub(super) fn row_dot(tone: Tone) -> Div {
    match tone {
        Tone::Warn | Tone::Bad => status_dot(tone),
        Tone::Ok | Tone::Neutral => div().flex_none().size(px(8.0)),
    }
}

/// "Offline since 21:12", "Never online", "Degraded", "Online".
pub(super) fn device_state(clock: &Clock, node: &NodeSummary) -> String {
    let status = DeviceStatus::parse(&node.status);
    match status {
        // Another server says so, and nobody measured since when.
        DeviceStatus::Offline if node.last_seen_unix <= 0 && is_connected(node) => {
            status.label().to_owned()
        }
        // The Hub has no time for a device that was never online.
        DeviceStatus::Offline if node.last_seen_unix <= 0 => "Never online".to_owned(),
        DeviceStatus::Offline => clock.since(status.label(), Some(node.last_seen_unix)),
        // A server that does not answer says nothing about the devices behind it.
        DeviceStatus::Unknown if is_connected(node) => "Unknown".to_owned(),
        _ => status.label().to_owned(),
    }
}

/// A device name that opens the device. Plain text when the Hub does not list the device.
pub(super) fn device_link(
    ui: &Ui,
    id: impl Into<SharedString>,
    asset_id: &str,
    fallback: &str,
    cx: &Context<DesktopShell>,
) -> AnyElement {
    device_link_like(link, ui, id, asset_id, fallback, cx)
}

/// A [`device_link`] for the rows of a list.
pub(super) fn device_link_in_row(
    ui: &Ui,
    id: impl Into<SharedString>,
    asset_id: &str,
    fallback: &str,
    cx: &Context<DesktopShell>,
) -> AnyElement {
    device_link_like(quiet_link, ui, id, asset_id, fallback, cx)
}

fn device_link_like(
    link: fn(SharedString, String) -> Stateful<Div>,
    ui: &Ui,
    id: impl Into<SharedString>,
    asset_id: &str,
    fallback: &str,
    cx: &Context<DesktopShell>,
) -> AnyElement {
    if ui.state.node(asset_id).is_none() {
        let text = if fallback.is_empty() {
            asset_id
        } else {
            fallback
        };
        return div()
            .min_w(px(0.0))
            .truncate()
            .child(SharedString::from(text))
            .into_any_element();
    }
    let name = ui.state.device_name(asset_id).to_owned();
    let asset_id = asset_id.to_owned();
    link(id.into(), name)
        .on_click(cx.listener(move |shell, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            shell.open_device(&asset_id, cx);
        }))
        .into_any_element()
}

/// Links one after the other, wrapping when there is no room.
pub(super) fn link_list(links: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_x(px(12.0))
        .gap_y(px(4.0))
        .text_body()
        .children(links)
}

/// The button for a Hub action, or nothing when this person may not do it. It says what is
/// going on until the Hub has answered.
pub(super) fn hub_button(
    ui: &Ui,
    id: impl Into<SharedString>,
    action: HubAction,
    kind: ButtonKind,
    cx: &Context<DesktopShell>,
) -> Option<Stateful<Div>> {
    if !ui.state.allows(&action) {
        return None;
    }
    if ui.state.is_pending(&action) {
        return Some(small(button(id, action.busy_label(), kind)).opacity(0.6));
    }
    let id = id.into();
    Some(
        small(button(id, action.label(), kind)).on_click(cx.listener(
            move |shell, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                shell.ask(action.clone(), window, cx);
            },
        )),
    )
}

/// The menu at the end of a row. Actions that this person may not do are left out, and without
/// any item there is no menu.
pub(super) struct ActionMenu<'a> {
    ui: &'a Ui<'a>,
    shell: WeakEntity<DesktopShell>,
    id: SharedString,
    menu: RowMenu,
    is_empty: bool,
}

impl<'a> ActionMenu<'a> {
    pub fn new(
        ui: &'a Ui<'a>,
        id: impl Into<SharedString>,
        name: &str,
        cx: &Context<DesktopShell>,
    ) -> Self {
        let id: SharedString = id.into();
        Self {
            ui,
            shell: cx.weak_entity(),
            menu: RowMenu::new(id.clone(), format!("Actions for {name}")),
            id,
            is_empty: true,
        }
    }

    pub fn hub(self, action: HubAction) -> Self {
        if !self.ui.state.allows(&action) {
            return self;
        }
        let (label, danger) = (action.label(), action.is_danger());
        self.push(label, danger, move |shell, window, cx| {
            shell.ask(action.clone(), window, cx);
        })
    }

    /// Something else than a Hub action, such as a form.
    pub fn item(
        self,
        label: &'static str,
        run: impl Fn(&mut DesktopShell, &mut Window, &mut Context<DesktopShell>) + 'static,
    ) -> Self {
        self.push(label, false, run)
    }

    /// Like [`Self::item`], for something that cannot be undone.
    pub fn danger_item(
        self,
        label: &'static str,
        run: impl Fn(&mut DesktopShell, &mut Window, &mut Context<DesktopShell>) + 'static,
    ) -> Self {
        self.push(label, true, run)
    }

    pub fn when(self, condition: bool, add: impl FnOnce(Self) -> Self) -> Self {
        if condition { add(self) } else { self }
    }

    fn push(
        mut self,
        label: &'static str,
        danger: bool,
        run: impl Fn(&mut DesktopShell, &mut Window, &mut Context<DesktopShell>) + 'static,
    ) -> Self {
        let shell = self.shell.clone();
        let item = format!("{}-{}", self.id, label.to_lowercase().replace(' ', "-"));
        let run = move |window: &mut Window, cx: &mut gpui::App| {
            let _ = shell.update(cx, |shell, cx| run(shell, window, cx));
        };
        self.menu = if danger {
            self.menu.danger_item(item, label, run)
        } else {
            self.menu.item(item, label, run)
        };
        self.is_empty = false;
        self
    }

    pub fn build(self) -> Option<RowMenu> {
        (!self.is_empty).then_some(self.menu)
    }
}

/// A button that opens a form.
pub(super) fn form_button(
    button: Stateful<Div>,
    form: impl Fn() -> Form + 'static,
    cx: &Context<DesktopShell>,
) -> Stateful<Div> {
    button.on_click(cx.listener(move |shell, _: &ClickEvent, window, cx| {
        cx.stop_propagation();
        shell.open_form(form(), window, cx);
    }))
}

/// "Silence alerts" for a device, or "End silence" while they are silenced.
pub(super) fn silence_item<'a>(menu: ActionMenu<'a>, device: Target) -> ActionMenu<'a> {
    let (state, now) = (menu.ui.state, menu.ui.clock.now_unix());
    match state.infra.silence_of(&device.id, now) {
        Some(silence) => {
            let silence_id = silence.id.clone();
            menu.hub(HubAction::EndSilence { device, silence_id })
        }
        None => {
            let may = state.can("alerts:write");
            menu.when(may, |menu| {
                menu.item("Silence alerts", move |shell, window, cx| {
                    let form = Form::Silence {
                        subject: SilenceSubject::Device(device.clone()),
                        hours: SILENCE_HOURS[0],
                    };
                    shell.open_form(form, window, cx);
                })
            })
        }
    }
}

/// "Alerts silenced until 21:00", while a silence of the device lasts.
pub(super) fn silenced(ui: &Ui, asset_id: &str) -> Option<String> {
    let silence = ui.state.infra.silence_of(asset_id, ui.clock.now_unix())?;
    let until = ui.clock.short(silence.ends_unix);
    Some(format!("Alerts silenced until {until}"))
}

/// The close button of a detail panel.
pub(super) fn close_panel(cx: &Context<DesktopShell>) -> impl IntoElement {
    icon_button("close-panel", Icon::Close, "Close")
        .on_click(on_click(cx, |shell, _, cx| shell.close_panel(cx)))
}

/// A sheet of rows, or the reason why there are none. For lists that stay short; the ones that
/// grow with the number of devices use [`super::long_list`].
pub(super) fn list_sheet(
    ui: &Ui,
    rows: Vec<AnyElement>,
    empty: impl FnOnce() -> Div,
    cx: &Context<DesktopShell>,
) -> Div {
    if rows.is_empty() {
        no_rows(ui, empty, cx)
    } else {
        sheet().children(rows)
    }
}

/// Why a page has no rows: still loading, no Hub, or `empty` when there is nothing to list.
pub(super) fn no_rows(ui: &Ui, empty: impl FnOnce() -> Div, cx: &Context<DesktopShell>) -> Div {
    let state = ui.state;
    if state.closed_pages.contains(&state.active_page) {
        return sheet().child(empty_state("You do not have access to this page", ""));
    }
    if !state.has_loaded(state.active_page) {
        return sheet().child(match &state.connection {
            ConnectionState::Connecting | ConnectionState::Connected => note("Loading"),
            _ if state.has_hub() => empty_state("Not connected", ""),
            _ => not_set_up(cx),
        });
    }
    if state.failed_pages.contains(&state.active_page) {
        // The line above the page says so, with a Retry button.
        return div();
    }
    sheet().child(empty())
}

/// Shown on every page until there is a Hub.
pub(super) fn not_set_up(cx: &Context<DesktopShell>) -> Div {
    empty_state("Not connected", "").child(
        primary_button("connect-hub", "Connect to a Hub").on_click(on_click(
            cx,
            |shell, window, cx| {
                shell.edit_connection(window, cx);
            },
        )),
    )
}

/// What helps when the Hub cannot be used: another try, or signing in again.
pub(super) fn problem_button(ui: &Ui, cx: &Context<DesktopShell>) -> Stateful<Div> {
    if ui.state.connection == ConnectionState::Offline(HubFailure::TokenRefused) {
        return small(secondary_button("sign-in-button", "Sign in"))
            .on_click(on_click(cx, |shell, window, cx| {
                shell.sign_in_again(window, cx)
            }));
    }
    retry_button(cx)
}

fn retry_button(cx: &Context<DesktopShell>) -> Stateful<Div> {
    small(secondary_button("retry-button", "Retry"))
        .on_click(on_click(cx, |shell, _, cx| shell.refresh(cx)))
}

/// The connection in a word and a time, the same on every page.
pub(crate) fn connection_words(state: &DesktopState, clock: &Clock) -> (Tone, String) {
    match &state.connection {
        ConnectionState::NotConnected => (Tone::Neutral, "Not connected".to_owned()),
        ConnectionState::Connecting => (Tone::Neutral, "Connecting".to_owned()),
        ConnectionState::Connected => (Tone::Ok, "Connected".to_owned()),
        ConnectionState::Offline(HubFailure::TokenRefused) => (Tone::Bad, "Signed out".to_owned()),
        ConnectionState::Offline(_) if state.has_synced() => {
            (Tone::Bad, clock.since("Offline", state.last_sync_unix))
        }
        ConnectionState::Offline(_) => (Tone::Bad, "Not connected".to_owned()),
    }
}

/// The problem to show above the page, if there is one.
pub(super) fn problem(state: &DesktopState, clock: &Clock) -> Option<String> {
    if let Some(error) = &state.setup_error {
        return Some(error.clone());
    }
    match (&state.connection, state.last_sync_unix) {
        (ConnectionState::Offline(failure), last_sync) => {
            let reason = failure.message(&state.settings.hub_url);
            Some(match last_sync {
                Some(unix) => format!("{reason} Showing data from {}.", clock.short(unix)),
                None => reason,
            })
        }
        (ConnectionState::Connected, _) if state.failed_pages.contains(&state.active_page) => {
            Some(format!("Could not load {}.", state.active_page.title()))
        }
        _ => None,
    }
}

/// Grey text at the end of a row.
pub(super) fn row_end(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_meta()
        .whitespace_nowrap()
        .child(text.into())
}

/// One line with a name and a quiet detail after it.
pub(super) fn one_line(name: impl IntoElement, detail: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_baseline()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(10.0))
        .child(div().text_name().truncate().child(name))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_meta()
                .truncate()
                .child(detail.into()),
        )
}

/// A state word in the colour of its tone.
pub(super) fn state_word(tone: Tone, word: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_meta()
        .whitespace_nowrap()
        .text_color(solid(tone.word()))
        .child(word.into())
}

#[cfg(test)]
mod tests {
    use super::{Clock, NodeSummary, device_state};

    /// Risk: a device that was never online says "Offline since" with a time nobody measured.
    #[test]
    fn a_device_that_was_never_online_has_no_offline_time() {
        let node: NodeSummary = serde_json::from_str(
            r#"{"asset_id":"pve02","name":"pve02","status":"offline","platform":"linux",
                "capabilities":[],"last_seen_unix":null}"#,
        )
        .unwrap();
        assert_eq!(device_state(&Clock::system(), &node), "Never online");
    }
}
