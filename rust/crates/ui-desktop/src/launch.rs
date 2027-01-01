//! The start of the app: the window opens first, then the app looks up which Hub to use.
//!
//! Reading files, the keychain and certificates can take a while, so none of it happens before
//! the first frame or on the thread that draws.

use std::sync::{Mutex, PoisonError};

use gpui::{AppContext, Context, Window};
use labtether_ui_state::{ConnectionState, DesktopState};
use tokio::sync::oneshot;

use crate::appearance::Appearance;
use crate::{Clock, DesktopShell, HubStore, LiveHubConfig, SavedHub};

/// The Hub set up outside the app, in `LABTETHER_*` variables. It wins over a saved one.
#[derive(Clone)]
pub struct Environment {
    pub hub_url: Option<String>,
    /// Also used for the saved Hub when there is no address.
    pub api_token: Option<String>,
    /// Path of a file with the CA certificate.
    pub ca_file: Option<String>,
    pub strict_pq: bool,
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            hub_url: None,
            api_token: None,
            ca_file: None,
            strict_pq: true,
        }
    }
}

impl Environment {
    pub fn read() -> Self {
        let filled = |name: &str| {
            let value = std::env::var(name).ok()?.trim().to_owned();
            (!value.is_empty()).then_some(value)
        };
        Self {
            hub_url: filled("LABTETHER_HUB_URL"),
            api_token: filled("LABTETHER_API_TOKEN"),
            ca_file: filled("LABTETHER_CA_CERT"),
            strict_pq: parse_strict_pq(filled("LABTETHER_TLS_STRICT_PQ").as_deref()),
        }
    }
}

fn parse_strict_pq(raw: Option<&str>) -> bool {
    raw.map(str::trim)
        .is_none_or(|value| value != "0" && !value.eq_ignore_ascii_case("false"))
}

/// What the app starts with.
#[derive(Default)]
pub struct Startup {
    pub environment: Environment,
    /// Where the app remembers a Hub. Without it nothing is saved.
    pub store: Option<HubStore>,
    /// Shown in Settings.
    pub version: String,
}

enum Found {
    Nothing,
    InEnvironment(LiveHubConfig),
    Saved(SavedHub),
    /// The address and why the certificate for it cannot be used.
    Problem(String, String),
}

fn look_up(environment: &Environment, store: Option<&HubStore>) -> Found {
    let Some(hub_url) = environment.hub_url.clone() else {
        return store
            .and_then(HubStore::load)
            .map_or(Found::Nothing, Found::Saved);
    };
    let ca_pem = match &environment.ca_file {
        Some(path) => match std::fs::read(path) {
            Ok(pem) => Some(pem),
            Err(_) => {
                let reason = format!("Could not read CA certificate file: {path}");
                return Found::Problem(hub_url, reason);
            }
        },
        None => None,
    };
    Found::InEnvironment(LiveHubConfig {
        hub_url,
        api_token: environment.api_token.clone(),
        ca_pem,
        strict_pq: environment.strict_pq,
        ..LiveHubConfig::default()
    })
}

/// The Hub to use, and the theme that a person chose.
type Saved = (Found, Appearance);

fn look_up_all(environment: &Environment, store: Option<&HubStore>) -> Saved {
    let appearance = store.map(HubStore::load_appearance).unwrap_or_default();
    (look_up(environment, store), appearance)
}

static PRELOADED: Mutex<Option<oneshot::Receiver<Saved>>> = Mutex::new(None);

/// Starts reading saved Hub config and warming the OS timezone database on a background thread
/// before the windowing platform boots, so startup overlaps disk I/O with OS initialization.
pub fn warm_startup(environment: Environment, store: Option<HubStore>) {
    let (tx, rx) = oneshot::channel();
    if let Ok(mut slot) = PRELOADED.lock() {
        *slot = Some(rx);
    }
    let _ = std::thread::Builder::new()
        .name("startup-preload".to_owned())
        .spawn(move || {
            let _ = Clock::system();
            let _ = tx.send(look_up_all(&environment, store.as_ref()));
        });
}

fn take_preloaded() -> Option<oneshot::Receiver<Saved>> {
    PRELOADED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

impl DesktopShell {
    /// The app as a person starts it.
    pub fn open(startup: Startup, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut shell = Self::new(DesktopState::default(), window, cx);
        shell.store = startup.store;
        if !startup.version.is_empty() {
            shell.version = startup.version;
        }
        shell.state.starting = true;
        shell.state.begin_connect();

        let environment = startup.environment;
        let store = shell.store.clone();
        let api_token = environment.api_token.clone();
        let preloaded = take_preloaded();
        let search = cx.background_spawn(async move {
            if let Some(rx) = preloaded
                && let Ok(found) = rx.await
            {
                return found;
            }
            look_up_all(&environment, store.as_ref())
        });
        cx.spawn_in(window, async move |shell, cx| {
            let (found, appearance) = search.await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                shell.state.starting = false;
                shell.use_appearance(appearance, window, cx);
                shell.use_found(found, api_token, window, cx);
                cx.notify();
            });
        })
        .detach();
        shell
    }

    fn use_found(
        &mut self,
        found: Found,
        api_token: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.state;
        match found {
            Found::Nothing => {
                state.connection = ConnectionState::NotConnected;
                self.inputs
                    .hub_address
                    .update(cx, |input, cx| input.focus(window, cx));
            }
            Found::Saved(hub) => {
                state.configure_settings(hub.hub_url.clone(), api_token.is_some());
                self.connect_to_saved_hub(hub, api_token, cx);
            }
            Found::InEnvironment(config) => {
                state.settings.from_environment = true;
                if state.configure_settings(config.hub_url.clone(), config.api_token.is_some()) {
                    self.connect_to(config, cx);
                } else {
                    state.connection = ConnectionState::NotConnected;
                    state.setup_error = state.settings.validation_error.clone();
                }
            }
            Found::Problem(hub_url, reason) => {
                state.settings.from_environment = true;
                state.configure_settings(hub_url, api_token.is_some());
                state.connection = ConnectionState::NotConnected;
                state.setup_error = Some(reason);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_strict_pq;

    /// Risk: leaving `LABTETHER_TLS_STRICT_PQ` unset turns off post-quantum TLS, or `0` and
    /// `false` do not.
    #[test]
    fn post_quantum_tls_is_required_unless_turned_off() {
        for on in [None, Some(""), Some("true"), Some("1")] {
            assert!(parse_strict_pq(on));
        }
        for off in ["false", "0", "FALSE", " false "] {
            assert!(!parse_strict_pq(Some(off)));
        }
    }
}
