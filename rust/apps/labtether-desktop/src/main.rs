//! Thin GPUI entry point for the LabTether desktop application.

use gpui::{App, AppContext, QuitMode, WindowOptions};
use labtether_ui_desktop::DesktopShell;
use labtether_ui_state::DesktopState;

fn main() {
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let opening = cx.open_window(WindowOptions::default(), |_window, cx| {
                cx.new(|_| DesktopShell::new(DesktopState::default()))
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
