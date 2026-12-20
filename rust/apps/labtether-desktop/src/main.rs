//! Thin GPUI entry point for the LabTether desktop application.

use gpui::{App, AppContext, QuitMode, WindowOptions};
use labtether_ui_desktop::DesktopShell;
use labtether_ui_state::DesktopState;

fn initial_state_from_env() -> DesktopState {
    let mut state = DesktopState::default();
    let has_token =
        std::env::var("LABTETHER_API_TOKEN").is_ok_and(|value| !value.trim().is_empty());

    if let Ok(raw) = std::env::var("LABTETHER_HUB_URL")
        && !raw.trim().is_empty()
    {
        state.configure_settings(raw, has_token);
    } else {
        state.settings.has_token = has_token;
    }
    state
}

fn main() {
    let initial_state = initial_state_from_env();
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            let opening = cx.open_window(WindowOptions::default(), |_window, cx| {
                cx.new(|_| DesktopShell::new(initial_state))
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
