//! [`DesktopShell`] integration for opening, connecting, and focusing [`RemoteScreen`].

use gpui::{App, AppContext, Context, Entity, Subscription, Window};
use labtether_ui_state::{Page, Target, ToastLevel};

use super::{RemoteScreen, ScreenEvent, offer};
use crate::DesktopShell;

impl DesktopShell {
    pub(crate) fn new_remote_screen(
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RemoteScreen> {
        let screen = cx.new(|cx| RemoteScreen::new(window, cx));
        // Subscribe to explicit shell-visible transitions instead of observing every frame
        // so 30–60 FPS video updates repaint only RemoteScreen, not the whole DesktopShell.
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
                cx.notify();
            }
            // The page itself says why.
            ScreenEvent::Ended(_) if on_page => cx.notify(),
            ScreenEvent::Ended(reason) => {
                let device = screen.read(cx).device_name().to_owned();
                let words = format!("Remote View of {device} closed. {reason}");
                self.notify_person(ToastLevel::Error, words, cx);
                cx.notify();
            }
            ScreenEvent::ShellChanged => cx.notify(),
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
