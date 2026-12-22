//! The screen of a device on the Remote View page: one at a time.
//!
//! - `connection` talks to the Hub on a thread of its own.
//! - `offer` is what the agent of a device says about its screen.
//! - `picture` keeps the screen in tiles, and `pointer` the mouse.
//! - `view` draws it all and takes the clicks and keys.

mod connection;
pub(crate) mod offer;
pub(crate) mod picture;
mod pointer;
mod view;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, ClipboardItem, Context, Entity, EventEmitter,
    FocusHandle, Modifiers, Pixels, Point, Subscription, Task, Window,
};
use labtether_rfb::{KeyPress, Keyboard, Mode, PointerKind, Rect, TextProblem};
use labtether_ui_kit::{TextInput, TextInputEvent};
use labtether_ui_state::{Page, Target, ToastLevel};

use crate::keybindings::IN_BROWSER;
use crate::{DesktopShell, LiveHubConfig};
use connection::{Command, Connection, End, Update, Wanted};
use picture::{Picture, Place};
use pointer::Pointer;

/// What the page has to do for the screen.
pub(crate) enum ScreenEvent {
    /// The picture is there.
    Opened,
    /// The device, or why it cannot be reached, ended it.
    Ended(String),
    /// The keys go back to the app.
    KeyboardFree,
    Say(ToastLevel, String),
}

pub(crate) struct RemoteScreen {
    /// The device that a person chose, open or not.
    device: Option<Target>,
    pub(crate) password: Entity<TextInput>,
    pub(crate) view_only: bool,
    is_scaled: bool,
    is_full_screen: bool,
    /// The window filled the screen when its size changed last.
    in_full_screen: bool,
    /// The person sits in front of a Mac.
    on_mac: bool,
    problem: Option<End>,
    live: Option<Live>,
    picture: Picture,
    /// A picture came that was not drawn yet.
    is_fresh: bool,
    /// Where the picture is in the window.
    area: Rc<Cell<Bounds<Pixels>>>,
    pan: Point<f32>,
    /// Holds the keyboard while the keys go to the device.
    focus: FocusHandle,
    window: AnyWindowHandle,
    _subscriptions: Vec<Subscription>,
}

struct Live {
    connection: Connection,
    on_mac: bool,
    mode: Mode,
    /// Signed in, so there is something to show.
    is_ready: bool,
    /// The Hub records what is on the screen.
    is_recorded: bool,
    keyboard: Keyboard,
    pointer: Pointer,
    /// The last pixel that the pointer was on.
    pixel: (u32, u32),
    /// The last text that was copied on the device.
    device_text: Option<String>,
    monitors: Vec<Rect>,
    /// The one monitor that the person looks at.
    monitor: Option<Rect>,
    /// What the pointer looks like on the device.
    pointer_kind: PointerKind,
    _updates: Task<()>,
}

impl EventEmitter<ScreenEvent> for RemoteScreen {}

impl RemoteScreen {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let password = cx.new(|cx| TextInput::new("vnc-password", "VNC password", cx).masked());
        let focus = cx.focus_handle();
        let screen = cx.weak_entity();
        let has_keyboard = focus.clone();
        let subscriptions = vec![
            cx.subscribe(&password, |screen, _, _: &TextInputEvent, cx| {
                screen.problem = None;
                cx.notify();
            }),
            cx.on_blur(&focus, window, |screen, _, cx| screen.release_all(cx)),
            cx.observe_window_activation(window, |screen, window, cx| {
                if !window.is_window_active() {
                    screen.release_all(cx);
                }
            }),
            cx.observe_window_bounds(window, Self::follow_full_screen),
            // Before the shortcuts of the app, which would keep Tab, Escape and Ctrl+K.
            cx.intercept_keystrokes(move |event, window, cx| {
                if !has_keyboard.is_focused(window) {
                    return;
                }
                let taken = screen.update(cx, |screen, _| screen.key_down(event, window));
                if taken.unwrap_or(false) {
                    cx.stop_propagation();
                }
            }),
        ];
        Self {
            device: None,
            password,
            view_only: false,
            is_scaled: true,
            is_full_screen: false,
            in_full_screen: false,
            on_mac: cx.platform_info().is_mac(),
            problem: None,
            live: None,
            picture: Picture::default(),
            is_fresh: false,
            area: Rc::default(),
            pan: Point::default(),
            focus,
            window: window.window_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn device(&self) -> Option<&Target> {
        self.device.as_ref()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.is_ready)
    }

    pub(crate) fn is_connecting(&self) -> bool {
        self.live.as_ref().is_some_and(|live| !live.is_ready)
    }

    pub(crate) fn is_full_screen(&self) -> bool {
        self.is_full_screen && self.is_open()
    }

    /// Why the password does not work.
    pub(crate) fn password_problem(&self) -> Option<&str> {
        match &self.problem {
            Some(End::Password(words)) => Some(words),
            _ => None,
        }
    }

    /// Any other reason why there is no screen.
    pub(crate) fn problem(&self) -> Option<&str> {
        match &self.problem {
            Some(End::Failed(words)) => Some(words),
            _ => None,
        }
    }

    /// Gets ready to open `device`. The screen of another device closes.
    fn choose(
        &mut self,
        device: Target,
        asks_password: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.device.as_ref().map(|now| &now.id) != Some(&device.id) {
            self.disconnect(window, cx);
            self.password.update(cx, |input, cx| input.set_text("", cx));
            self.problem = None;
            self.device = Some(device);
        }
        if self.live.is_none() && asks_password {
            self.password
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn forget_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.disconnect(window, cx);
        self.password.update(cx, |input, cx| input.set_text("", cx));
        self.problem = None;
        self.device = None;
    }

    fn connect(
        &mut self,
        hub: LiveHubConfig,
        can_control: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(device) = self.device.as_ref().filter(|_| self.live.is_none()) else {
            return;
        };
        let mode = if self.view_only || !can_control {
            Mode::ViewOnly
        } else {
            Mode::Control
        };
        let (connection, mut updates) = Connection::start(Wanted {
            hub,
            asset_id: device.id.clone(),
            mode,
            password: Some(self.password.read(cx).text().to_owned()),
        });
        let task = cx.spawn_in(window, async move |screen, cx| {
            while let Some(update) = updates.recv().await {
                let handled = screen.update_in(cx, |screen, window, cx| {
                    screen.take_update(update, window, cx);
                });
                if handled.is_err() {
                    return;
                }
            }
            // Its thread ended without a reason.
            let _ = screen.update_in(cx, |screen, window, cx| {
                screen.take_update(Update::Ended(connection::lost()), window, cx);
            });
        });
        self.problem = None;
        self.live = Some(Live {
            connection,
            on_mac: self.on_mac,
            mode,
            is_ready: false,
            is_recorded: false,
            keyboard: Keyboard::default(),
            pointer: Pointer::default(),
            pixel: (0, 0),
            device_text: None,
            monitors: Vec::new(),
            monitor: None,
            pointer_kind: PointerKind::default(),
            _updates: task,
        });
        cx.notify();
    }

    pub(crate) fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.take().is_none() {
            return;
        }
        self.picture.clear().forget(window, cx);
        self.is_fresh = false;
        if self.is_full_screen {
            self.toggle_full_screen(window, cx);
        }
        cx.notify();
    }

    fn take_update(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &mut self.live else {
            return;
        };
        match update {
            Update::Ready { is_recorded } => {
                live.is_ready = true;
                live.is_recorded = is_recorded;
                self.password.update(cx, |input, cx| input.set_text("", cx));
                cx.emit(ScreenEvent::Opened);
            }
            Update::Picture {
                tiles,
                width,
                height,
            } => {
                self.picture.update(tiles, width, height).forget(window, cx);
                self.is_fresh = true;
            }
            Update::Monitors(monitors) => {
                live.monitors = monitors;
                // Somebody moved it, or took it away.
                if live.monitor.is_some_and(|it| !live.monitors.contains(&it)) {
                    live.look_at(None);
                }
            }
            Update::Pointer(kind) => live.pointer_kind = kind,
            Update::Clipboard(text) => live.device_text = Some(text),
            Update::Copied(sent) => self.say_copied(sent, cx),
            Update::Ended(end) => {
                let was_ready = live.is_ready;
                self.disconnect(window, cx);
                match &end {
                    End::Password(_) => {
                        self.password
                            .update(cx, |input, cx| input.focus(window, cx));
                    }
                    End::Failed(words) if was_ready => {
                        cx.emit(ScreenEvent::Ended(words.clone()));
                    }
                    End::Failed(_) => {}
                }
                self.problem = Some(end);
            }
        }
        cx.notify();
    }

    fn toggle_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_full_screen = !self.is_full_screen;
        if window.is_fullscreen() != self.is_full_screen {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    /// A browser leaves the full screen when a person presses Escape, and only says so. Then the
    /// rest of the app comes back.
    fn follow_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_there = std::mem::replace(&mut self.in_full_screen, window.is_fullscreen());
        if IN_BROWSER && self.is_full_screen && was_there && !self.in_full_screen {
            self.is_full_screen = false;
            cx.notify();
        }
    }

    /// The open screen, if this person may use its mouse and keyboard.
    fn controlled(&mut self) -> Option<&mut Live> {
        let live = self.live.as_mut()?;
        (live.is_ready && live.mode == Mode::Control).then_some(live)
    }

    fn is_controlled(&self) -> bool {
        let live = self.live.as_ref();
        live.is_some_and(|live| live.mode == Mode::Control)
    }

    fn is_recorded(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.is_recorded)
    }

    fn place(&self, window: &Window) -> Place {
        let (area, part) = (self.area.get(), self.part());
        if self.is_scaled {
            Place::scaled(area, part)
        } else {
            Place::real_size(area, part, self.pan, window.scale_factor())
        }
    }

    /// The part of the screen in view: one monitor, or all of them.
    fn part(&self) -> Rect {
        let whole = self.picture.whole();
        let monitor = self.live.as_ref().and_then(|live| live.monitor);
        let part = monitor.map_or(whole, |monitor| monitor.overlap(whole));
        if part.is_empty() { whole } else { part }
    }

    /// A browser gives the clipboard later, and may ask the person first.
    #[cfg(target_family = "wasm")]
    fn send_clipboard(&mut self, cx: &mut Context<Self>) {
        let read = cx.read_from_clipboard_async();
        cx.spawn(async move |screen, cx| {
            let read = read.await;
            let _ = screen.update(cx, |screen, cx| match read {
                Ok(item) => screen.send_copied(item, cx),
                Err(_) => {
                    let words = "The browser did not let LabTether read the clipboard.";
                    cx.emit(ScreenEvent::Say(ToastLevel::Error, words.to_owned()));
                }
            });
        })
        .detach();
    }

    #[cfg(not(target_family = "wasm"))]
    fn send_clipboard(&mut self, cx: &mut Context<Self>) {
        let item = cx.read_from_clipboard();
        self.send_copied(item, cx);
    }

    fn send_copied(&mut self, item: Option<ClipboardItem>, cx: &mut Context<Self>) {
        let text = item.and_then(|item| item.text());
        let text = text.filter(|text| !text.is_empty());
        let Some(live) = self.controlled() else {
            return;
        };
        match text {
            Some(text) => live.connection.send(Command::Clipboard(text)),
            None => {
                let words = "The clipboard holds no text.".to_owned();
                cx.emit(ScreenEvent::Say(ToastLevel::Error, words));
            }
        }
    }

    fn say_copied(&self, sent: Result<(), TextProblem>, cx: &mut Context<Self>) {
        let (level, words) = match sent {
            Ok(()) => {
                let words = format!("Sent the clipboard to {}.", self.device_name());
                (ToastLevel::Info, words)
            }
            Err(TextProblem::Letters) => {
                let words = "The clipboard holds characters that VNC cannot send.";
                (ToastLevel::Error, words.to_owned())
            }
            Err(TextProblem::TooLong) => {
                let words = "The text on the clipboard is too long to send.";
                (ToastLevel::Error, words.to_owned())
            }
        };
        cx.emit(ScreenEvent::Say(level, words));
    }

    fn copy_from_device(&mut self, cx: &mut Context<Self>) {
        let text = self.live.as_ref().and_then(|live| live.device_text.clone());
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            let words = format!("Copied the clipboard of {}.", self.device_name());
            cx.emit(ScreenEvent::Say(ToastLevel::Info, words));
        }
    }

    fn device_name(&self) -> &str {
        self.device.as_ref().map_or("", |device| &device.name)
    }

    /// Nothing may stay down on the device when the keyboard and mouse go somewhere else.
    fn release_all(&mut self, cx: &mut Context<Self>) {
        if let Some(live) = self.controlled() {
            let presses = live.keyboard.release_all();
            live.send_keys(presses);
            if let Some(buttons) = live.pointer.release_all() {
                live.point(buttons, live.pixel);
            }
        }
        cx.notify();
    }
}

impl Live {
    fn look_at(&mut self, monitor: Option<Rect>) {
        self.monitor = monitor;
        self.connection.send(Command::LookAt(monitor));
    }

    fn send_keys(&self, presses: Vec<KeyPress>) {
        for press in presses {
            self.connection.send(Command::Press(press));
        }
    }

    fn point(&mut self, buttons: u8, pixel: (u32, u32)) {
        self.pixel = pixel;
        let (x, y) = pixel;
        self.connection.send(Command::Point { buttons, x, y });
    }

    fn hold(&mut self, modifiers: Modifiers) {
        let presses = self.keyboard.hold(labtether_rfb::Modifiers {
            shift: modifiers.shift,
            control: modifiers.control,
            alt: modifiers.alt,
            // Cmd belongs to the Mac in front of the person.
            platform: modifiers.platform && !self.on_mac,
        });
        self.send_keys(presses);
    }
}

impl DesktopShell {
    pub(crate) fn new_remote_screen(
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RemoteScreen> {
        let screen = cx.new(|cx| RemoteScreen::new(window, cx));
        subscriptions.push(cx.observe(&screen, |_, _, cx| cx.notify()));
        subscriptions.push(cx.subscribe_in(&screen, window, Self::on_screen_event));
        screen
    }

    fn on_screen_event(
        &mut self,
        screen: &Entity<RemoteScreen>,
        event: &ScreenEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_page = self.state.active_page == Page::RemoteView;
        match event {
            ScreenEvent::Opened => {
                if on_page && self.state.dialog.is_none() && !self.state.palette.open {
                    let focus = screen.read(cx).focus.clone();
                    window.focus(&focus, cx);
                }
            }
            // The page itself says why.
            ScreenEvent::Ended(_) if on_page => {}
            ScreenEvent::Ended(reason) => {
                let device = screen.read(cx).device_name().to_owned();
                let words = format!("Remote View of {device} closed. {reason}");
                self.notify_person(ToastLevel::Error, words, cx);
            }
            ScreenEvent::KeyboardFree => window.focus(&self.focus, cx),
            ScreenEvent::Say(level, words) => self.notify_person(*level, words.clone(), cx),
        }
    }

    /// Opens the Remote View page with this device chosen.
    pub(crate) fn choose_screen(
        &mut self,
        device: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let node = self.state.node(&device.id);
        let asks_password = node.is_some_and(offer::may_have_password);
        self.remote.update(cx, |screen, cx| {
            screen.choose(device, asks_password, window, cx);
        });
        self.select_page(Page::RemoteView, cx);
    }

    pub(crate) fn connect_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hub) = self.session_config.clone() else {
            return;
        };
        let can_control = self.state.can("remote-view:write");
        self.remote.update(cx, |screen, cx| {
            screen.connect(hub, can_control, window, cx);
        });
    }

    /// For when the app leaves the Hub that the screen came from.
    pub(crate) fn leave_screen(&mut self, cx: &mut Context<Self>) {
        let screen = self.remote.clone();
        let window = screen.read(cx).window;
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                screen.update(cx, |screen, cx| screen.forget_device(window, cx));
            });
        });
    }

    pub(crate) fn has_full_screen(&self, cx: &App) -> bool {
        self.state.active_page == Page::RemoteView && self.remote.read(cx).is_full_screen()
    }
}
