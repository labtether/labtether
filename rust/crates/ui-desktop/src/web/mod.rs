//! LabTether in a browser. The Hub is the one that sent the page, and the browser holds the
//! session in a cookie, so there is no Hub address, certificate or saved token here.

mod sign_in;
pub(crate) mod socket;

use gpui::{Context, Entity, Task, Window};
use labtether_client_core::HubClient;
use labtether_client_core::sso::WEB_REDIRECT_PATH;
use labtether_ui_kit::TextInput;
use labtether_ui_state::{DesktopState, HubFailure};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{Event, EventTarget};

use crate::appearance::Appearance;
use crate::{DesktopShell, LiveHubConfig, address};
pub(crate) use sign_in::Gate;

const APPEARANCE: &str = "labtether-appearance";

/// Keeps the theme in this browser. One that keeps nothing follows the system.
pub(crate) fn save_appearance(appearance: Appearance) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(APPEARANCE, appearance.word());
    }
}

fn saved_appearance() -> Appearance {
    let word = storage().and_then(|storage| storage.get_item(APPEARANCE).ok()?);
    word.map_or(Appearance::System, |word| Appearance::parse(&word))
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// What only the browser needs.
pub(crate) struct WebShell {
    pub(crate) gate: Gate,
    pub(crate) password_again: Entity<TextInput>,
    /// Takes the code of a two-factor sign-in, after the password was right.
    challenge: Option<String>,
    /// The name of the single sign-on that the Hub offers.
    pub(crate) provider: Option<String>,
    asking_ways: Task<()>,
    /// The question to the Hub that the sign-in waits for.
    asking: Task<()>,
    /// The path in the address bar.
    path: Option<String>,
    title: String,
    _listeners: Vec<Listener>,
}

impl WebShell {
    pub(crate) fn new(cx: &mut Context<DesktopShell>) -> Self {
        Self {
            gate: Gate::Asking { no_answer: false },
            password_again: sign_in::password_again(cx),
            challenge: None,
            provider: None,
            asking_ways: Task::ready(()),
            asking: Task::ready(()),
            path: None,
            title: String::new(),
            _listeners: Vec::new(),
        }
    }
}

impl DesktopShell {
    /// The app as a person opens it in a browser.
    pub fn open_in_browser(version: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut shell = Self::new(DesktopState::default(), window, cx);
        shell.version = version.to_owned();
        shell.state.starting = true;
        shell.use_appearance(saved_appearance(), window, cx);
        let Some(browser) = web_sys::window() else {
            return shell;
        };
        let location = browser.location();
        let path = location.pathname().unwrap_or_default();
        shell
            .state
            .configure_settings(location.origin().unwrap_or_default(), false);
        shell.web._listeners = vec![
            Self::follow_back_and_forward(&browser, window, cx),
            Self::keep_open_terminals(&browser, window, cx),
        ];
        if path == WEB_REDIRECT_PATH {
            shell.come_back(location.href().unwrap_or_default(), window, cx);
        } else {
            address::open(&mut shell.state, &path);
            shell.ask_who_is_here(window, cx);
        }
        shell
    }

    /// The browser asks before it closes a page with a shell or a screen that is open. Some keys
    /// of a shell close a tab, and a page cannot take them.
    fn keep_open_terminals(
        browser: &web_sys::Window,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Listener {
        let shell = cx.entity().downgrade();
        let mut cx = window.to_async(cx);
        on_event(browser, "beforeunload", move |event| {
            let is_open = shell.update(&mut cx, |shell, cx| {
                shell.terminals.has_open(cx) || shell.remote.read(cx).is_open()
            });
            if is_open.unwrap_or(false) {
                event.prevent_default();
            }
        })
    }

    fn follow_back_and_forward(
        browser: &web_sys::Window,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Listener {
        let shell = cx.entity().downgrade();
        let mut cx = window.to_async(cx);
        on_event(browser, "popstate", move |_| {
            let path = web_sys::window().and_then(|window| window.location().pathname().ok());
            let Some(path) = path else { return };
            let _ = shell.update_in(&mut cx, |shell, window, cx| {
                shell.state.palette.close();
                shell.close_dialog(window, cx);
                address::open(&mut shell.state, &path);
                shell.web.path = Some(path);
                cx.notify();
            });
        })
    }

    /// Keeps the address bar, the history and the title of the tab in step with the page. Called
    /// with every frame.
    pub(crate) fn show_address(&mut self, window: &mut Window) {
        let title = address::title_of(&self.state);
        if title != self.web.title {
            window.set_window_title(&title);
            self.web.title = title;
        }
        let path = address::path_of(&self.state);
        if self.web.path.as_ref() == Some(&path) {
            return;
        }
        let history = web_sys::window().and_then(|window| window.history().ok());
        if let Some(history) = history {
            let nothing = wasm_bindgen::JsValue::NULL;
            // The first page is already in the history.
            let _ = match &self.web.path {
                None => history.replace_state_with_url(&nothing, "", Some(&path)),
                Some(_) => history.push_state_with_url(&nothing, "", Some(&path)),
            };
        }
        self.web.path = Some(path);
    }
}

/// The client for the Hub that sent this page. The browser decides about certificates.
pub(crate) fn reach(_: &LiveHubConfig, url: &str) -> Result<(HubClient, ()), HubFailure> {
    let client = HubClient::in_browser(url).map_err(|_| HubFailure::UnknownAnswer)?;
    Ok((client, ()))
}

/// Listens until it is dropped.
pub(crate) struct Listener {
    target: EventTarget,
    name: &'static str,
    heard: Closure<dyn FnMut(Event)>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let heard = self.heard.as_ref().unchecked_ref();
        let _ = self
            .target
            .remove_event_listener_with_callback(self.name, heard);
    }
}

pub(crate) fn on_event(
    target: &EventTarget,
    name: &'static str,
    heard: impl FnMut(Event) + 'static,
) -> Listener {
    let heard = Closure::<dyn FnMut(Event)>::new(heard);
    let _ = target.add_event_listener_with_callback(name, heard.as_ref().unchecked_ref());
    Listener {
        target: target.clone(),
        name,
        heard,
    }
}
