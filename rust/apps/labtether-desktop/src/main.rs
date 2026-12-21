//! Thin GPUI entry point for the LabTether desktop application.

use std::time::Duration;

use gpui::{App, AppContext, Context, QuitMode, WindowOptions};
use labtether_ui_desktop::{DesktopShell, LiveHubConfig};
use labtether_ui_state::DesktopState;

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
const VERSION: &str = match option_env!("LABTETHER_DESKTOP_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

fn version_flag_requested(args: &[String]) -> bool {
    args.len() == 1 && matches!(args[0].as_str(), "--version" | "-V")
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn parse_strict_pq(raw: Option<&str>) -> bool {
    let Some(value) = raw else {
        return true;
    };
    let trimmed = value.trim();
    trimmed != "0" && !trimmed.eq_ignore_ascii_case("false")
}

fn strict_pq_from_env() -> bool {
    parse_strict_pq(non_empty_env("LABTETHER_TLS_STRICT_PQ").as_deref())
}

fn startup_from_env() -> (DesktopState, Option<LiveHubConfig>) {
    let mut state = DesktopState::default();
    let api_token = non_empty_env("LABTETHER_API_TOKEN");
    let has_token = api_token.is_some();

    let Some(raw_url) = non_empty_env("LABTETHER_HUB_URL") else {
        state.settings.has_token = has_token;
        return (state, None);
    };

    if !state.configure_settings(raw_url, has_token) {
        if let Some(err) = state.settings.validation_error.clone() {
            state.set_error(err);
        }
        return (state, None);
    }

    let ca_pem = match non_empty_env("LABTETHER_CA_CERT") {
        Some(path) => match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(_) => {
                state.set_error(format!("Could not read CA certificate file: {path}"));
                return (state, None);
            }
        },
        None => None,
    };

    let config = LiveHubConfig {
        hub_url: state.settings.hub_url.clone(),
        api_token,
        ca_pem,
        strict_pq: strict_pq_from_env(),
        poll_interval: DEFAULT_POLL_INTERVAL,
    };
    (state, Some(config))
}

fn build_shell(
    initial_state: DesktopState,
    live_config: Option<LiveHubConfig>,
    cx: &mut Context<DesktopShell>,
) -> DesktopShell {
    let Some(config) = live_config else {
        return DesktopShell::new(initial_state);
    };
    match DesktopShell::with_live_hub(initial_state.clone(), config, cx) {
        Ok(shell) => shell,
        Err(err) => {
            let mut fallback = initial_state;
            fallback.set_error(format!("Could not connect to Hub: {err}"));
            DesktopShell::new(fallback)
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if version_flag_requested(&args) {
        println!("labtether-desktop {VERSION}");
        return;
    }
    let (initial_state, live_config) = startup_from_env();
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            labtether_ui_desktop::keybindings::register_keybindings(cx);
            let opening = cx.open_window(WindowOptions::default(), |_window, cx| {
                cx.new(|cx| build_shell(initial_state, live_config, cx))
            });
            cx.spawn(async move |cx| {
                if let Err(err) = opening.await {
                    eprintln!("failed to open LabTether window: {err}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}

#[cfg(test)]
mod tests {
    use super::parse_strict_pq;

    /// Risk: leaving `LABTETHER_TLS_STRICT_PQ` unset could silently downgrade the desktop app
    /// from post-quantum TLS 1.3 (`X25519MLKEM768`), or an explicit `0`/`false` opt-out could
    /// fail to disable strict PQ mode.
    #[test]
    fn parse_strict_pq_defaults_true_unless_explicitly_disabled() {
        assert!(parse_strict_pq(None));
        assert!(parse_strict_pq(Some("")));
        assert!(parse_strict_pq(Some("true")));
        assert!(parse_strict_pq(Some("1")));
        assert!(!parse_strict_pq(Some("false")));
        assert!(!parse_strict_pq(Some("0")));
        assert!(!parse_strict_pq(Some("FALSE")));
        assert!(!parse_strict_pq(Some(" false ")));
    }
}
