//! Terminals on devices.
//!
//! - `link` keeps one shell connected, on the thread that talks to the Hub.
//! - `screen` is the emulator that the output goes into.
//! - `view` takes keys and the mouse, and `element` paints the cells.
//! - `keys` turns keys into what programs expect.

mod element;
mod keys;
mod link;
mod screen;
#[cfg(test)]
mod tests;
mod view;

use std::sync::Arc;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, KeyBinding, KeyBindingContextPredicate,
    NoAction, Subscription, Window, actions,
};
use labtether_ui_state::{NodeRecord, Page, Target, ToastLevel};

use link::Line;
pub(crate) use link::Shared;
pub use link::TerminalRequest;
pub(crate) use screen::{GridSize, Phase, Screen};
pub(crate) use view::{TerminalNews, TerminalView};

use crate::DesktopShell;
use crate::keybindings::{IN_BROWSER, ToggleCommandPalette, default_keybindings};

/// Key context of a terminal.
const KEY_CONTEXT: &str = "LtTerminal";

actions!(
    labtether_terminal,
    [
        /// Copies the selected text.
        CopySelection,
        /// Types the text of the clipboard.
        PasteText,
        /// Shows earlier lines.
        ScrollUp,
        /// Shows later lines.
        ScrollDown,
    ]
);

/// The keys of a terminal. All others belong to the shell, also the ones that are shortcuts of
/// the window elsewhere, such as Ctrl-R and Tab. Cmd is never a key of a shell.
pub(crate) fn key_bindings(cx: &App) -> Vec<KeyBinding> {
    let context = Some(KEY_CONTEXT);
    let on_mac = cx.platform_info().is_mac();
    let mut bindings: Vec<KeyBinding> = default_keybindings(on_mac)
        .iter()
        .filter_map(|binding| match binding.keystrokes() {
            [key] if !key.inner().modifiers.platform => Some(key.inner()),
            _ => None,
        })
        .filter_map(|key| {
            let keys = key.unparse(cx.platform_info().os);
            let here = KeyBindingContextPredicate::parse(KEY_CONTEXT).ok()?;
            KeyBinding::load(
                &keys,
                Box::new(NoAction),
                Some(here.into()),
                false,
                None,
                cx,
            )
            .ok()
        })
        .collect();
    bindings.extend([
        KeyBinding::new("shift-pageup", ScrollUp, context),
        KeyBinding::new("shift-pagedown", ScrollDown, context),
    ]);
    let (copy, paste): (&str, &[&str]) = if on_mac {
        ("cmd-c", &["cmd-v"])
    } else {
        // The way out with the keyboard: from here every page and device can be opened.
        bindings.push(KeyBinding::new(
            "ctrl-shift-k",
            ToggleCommandPalette,
            context,
        ));
        ("ctrl-shift-c", &["ctrl-shift-v", "shift-insert"])
    };
    bindings.push(KeyBinding::new(copy, CopySelection, context));
    // A page may not read the clipboard. The browser pastes by itself, see `TerminalView::paste`.
    if !IN_BROWSER {
        let paste = paste.iter().copied();
        bindings.extend(paste.map(|key| KeyBinding::new(key, PasteText, context)));
    }
    bindings
}

/// Whether a terminal can be opened on this device now.
pub(crate) fn offers_terminal(node: &NodeRecord) -> bool {
    node.connected && node.capabilities.iter().any(|name| name == "terminal")
}

/// One open terminal.
pub(crate) struct TerminalTab {
    pub id: u64,
    pub device: Target,
    pub is_console: bool,
    /// Tells two terminals on one device apart: 1, 2 and so on.
    number: usize,
    pub view: Entity<TerminalView>,
    /// The shell ends when this is dropped.
    line: Arc<Line>,
    _news: Subscription,
}

impl TerminalTab {
    pub fn title(&self) -> String {
        match self.number {
            1 => self.device.name.clone(),
            number => format!("{} {number}", self.device.name),
        }
    }

    pub fn send_break(&self) {
        let _ = self.line.send_break.try_send(());
    }
}

/// The tabs of the Terminal page.
#[derive(Default)]
pub(crate) struct Terminals {
    tabs: Vec<TerminalTab>,
    /// `None` while the page shows the devices to choose from.
    shown: Option<u64>,
    /// Whether a terminal was on screen when the window was drawn last.
    on_screen: bool,
    opened: u64,
}

impl Terminals {
    pub fn tabs(&self) -> &[TerminalTab] {
        &self.tabs
    }

    pub fn shown(&self) -> Option<&TerminalTab> {
        let id = self.shown?;
        self.tabs.iter().find(|tab| tab.id == id)
    }

    /// Whether a shell runs in one of the tabs.
    #[cfg(target_family = "wasm")]
    pub fn has_open(&self, cx: &App) -> bool {
        let mut tabs = self.tabs.iter();
        tabs.any(|tab| tab.view.read(cx).phase() == Phase::Open)
    }

    /// Ends every shell, because the Hub or the person is another one now.
    pub fn close_all(&mut self) {
        self.tabs.clear();
        self.shown = None;
    }
}

impl DesktopShell {
    /// Opens a new terminal on `device` in a tab of its own.
    pub(crate) fn open_terminal(
        &mut self,
        device: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_terminal_target(device, false, window, cx);
    }

    /// Opens an IPMI SOL or hardware serial console in a tab of its own.
    pub(crate) fn open_console(
        &mut self,
        console: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_terminal_target(console, true, window, cx);
    }

    fn open_terminal_target(
        &mut self,
        device: Target,
        is_console: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let taken = |number: usize| {
            let mut tabs = self.terminals.tabs.iter();
            tabs.any(|tab| {
                tab.device.id == device.id && tab.is_console == is_console && tab.number == number
            })
        };
        let number = (1..).find(|&number| !taken(number)).unwrap_or(1);
        self.terminals.opened += 1;
        let tab = self.start_terminal(self.terminals.opened, device, is_console, number, cx);
        let id = tab.id;
        self.terminals.tabs.push(tab);
        self.select_page(Page::Terminal, cx);
        self.show_terminal(Some(id), window, cx);
    }

    fn start_terminal(
        &mut self,
        id: u64,
        device: Target,
        is_console: bool,
        number: usize,
        cx: &mut Context<Self>,
    ) -> TerminalTab {
        let label = if is_console {
            format!("Console {}", device.name)
        } else {
            format!("Terminal on {}", device.name)
        };
        let (request, line) = if is_console {
            TerminalRequest::new_console(device.id.clone())
        } else {
            TerminalRequest::new(device.id.clone())
        };
        let (to_shell, shared) = (Arc::downgrade(&line), Arc::clone(&request.shared));
        let view =
            cx.new(|cx| TerminalView::new(format!("terminal-{id}"), label, to_shell, shared, cx));
        // Without a session the request is dropped, and the tab says so.
        if let Some(session) = &self.session {
            session.services.open_terminal(request);
        }
        let news = cx.subscribe(&view, |shell, _, news: &TerminalNews, cx| match news {
            TerminalNews::Refused(words) => {
                shell.notify_person(ToastLevel::Error, words.clone(), cx);
            }
        });
        TerminalTab {
            id,
            device,
            is_console,
            number,
            view,
            line,
            _news: news,
        }
    }

    /// Sends a serial BREAK signal to the active console session.
    pub(crate) fn send_terminal_break(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(tab) = self.terminals.tabs.iter().find(|tab| tab.id == id) {
            tab.send_break();
            self.notify_person(
                ToastLevel::Info,
                format!("Sent BREAK to {}.", tab.device.name),
                cx,
            );
        }
    }

    /// Shows a tab, or the devices to choose from.
    pub(crate) fn show_terminal(
        &mut self,
        id: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminals.shown = id;
        match self.terminals.shown() {
            Some(tab) => {
                let view = tab.view.clone();
                view.update(cx, |view, cx| view.focus(window, cx));
            }
            None => window.focus(&self.focus, cx),
        }
        cx.notify();
    }

    /// Closes a tab and ends its shell. The tab next to it comes up.
    pub(crate) fn close_terminal(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let terminals = &mut self.terminals;
        let Some(at) = terminals.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        terminals.tabs.remove(at);
        if terminals.shown == Some(id) {
            let next = terminals.tabs.get(at).or(terminals.tabs.last());
            let next = next.map(|tab| tab.id);
            self.show_terminal(next, window, cx);
        }
        cx.notify();
    }

    /// Starts a new shell in a tab whose shell ended.
    pub(crate) fn reopen_terminal(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = &self.terminals.tabs;
        let Some(at) = tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let (device, is_console, number) = (
            tabs[at].device.clone(),
            tabs[at].is_console,
            tabs[at].number,
        );
        self.terminals.tabs[at] = self.start_terminal(id, device, is_console, number, cx);
        self.show_terminal(Some(id), window, cx);
    }

    /// The keyboard goes back to the terminal when a dialog or the search closes above it.
    pub(crate) fn return_to_terminal(
        window_focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.on_focus(window_focus, window, Self::focus_page)
    }

    /// The keyboard goes to the terminal on screen, or else to the window.
    pub(crate) fn focus_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let covered = self.state.dialog.is_some() || self.state.palette.open;
        let on_page = self.state.active_page == Page::Terminal && !covered;
        match self.terminals.shown().filter(|_| on_page) {
            Some(tab) => tab.view.read(cx).focus.clone().focus(window, cx),
            None => window.focus(&self.focus, cx),
        }
        cx.notify();
    }

    /// A person who comes to the page can type at once.
    pub(crate) fn focus_new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.terminals.shown().is_some();
        let on_screen = self.state.active_page == Page::Terminal && shown;
        if on_screen && !self.terminals.on_screen {
            cx.defer_in(window, Self::focus_page);
        }
        self.terminals.on_screen = on_screen;
    }
}
