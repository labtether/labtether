//! The app of the LabTether agent. The agent itself is a service without windows; this is the
//! icon in the menu bar, the tray or the top bar that shows how it is, and that sets it up.

// Without this Windows opens a black console window behind the app.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod core;
mod form;
mod model;
mod panel;
// Not used yet: `main` calls it when the parts of the app come together.
#[allow(dead_code)]
mod replaced;
#[allow(dead_code)]
mod system;
mod window;

use gpui::{ActivationPolicy, App, QuitMode};
use labtether_ui_kit::{IconAssets, bind_text_input_keys};
use tokio::sync::mpsc;

use crate::core::Core;
use crate::model::Agent;
use crate::system::{Tray, TrayEvent};
use crate::window::Page;

const VERSION: &str = match option_env!("LABTETHER_AGENT_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// The app was started with the session of the person, so it opens nothing by itself.
const IN_BACKGROUND: &str = "--background";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.as_slice(), [flag] if flag == "--version" || flag == "-V") {
        println!("labtether-agent-app {VERSION}");
        return;
    }
    if !system::only_one() {
        return;
    }
    let is_quiet = args.iter().any(|arg| arg == IN_BACKGROUND);
    let app = gpui_platform::application()
        .with_assets(IconAssets)
        .with_quit_mode(QuitMode::Explicit);
    // `start` says the same, but by then the Dock has the app among its recent ones.
    #[cfg(target_os = "macos")]
    let app = app.with_windowing(gpui::WindowingRequest::Headless);
    // macOS: a second click on the app in the Finder starts nothing.
    app.on_reopen(|cx| core::toggle_panel(None, cx));
    app.run(move |cx: &mut App| start(is_quiet, cx));
}

fn start(is_quiet: bool, cx: &mut App) {
    cx.set_activation_policy(ActivationPolicy::Accessory);
    bind_text_input_keys(cx);
    #[cfg(target_os = "macos")]
    system::bind_keys(cx);
    let (sender, mut events) = mpsc::unbounded_channel();
    let tray = match Tray::new(sender) {
        Ok(tray) => Some(tray),
        Err(error) => {
            eprintln!("no icon: {error}");
            None
        }
    };
    let has_tray = tray.is_some();
    let core = Core::start(tray, cx);
    cx.spawn(async move |cx| {
        while let Some(event) = events.recv().await {
            cx.update(|cx| follow(event, cx));
        }
    })
    .detach();
    if core.read(cx).agent == Agent::Missing {
        core::open_window(Page::Setup, cx);
    } else if !has_tray {
        core::open_window(Page::Settings, cx);
    } else if !is_quiet {
        #[cfg(target_os = "macos")]
        system::open_panel();
        #[cfg(not(target_os = "macos"))]
        core::toggle_panel(None, cx);
    }
}

fn follow(event: TrayEvent, cx: &mut App) {
    match event {
        TrayEvent::Panel(anchor) => core::toggle_panel(anchor, cx),
        TrayEvent::OpenHub => core::open_hub(cx),
        TrayEvent::Settings => core::open_window(Page::Settings, cx),
        TrayEvent::Quit => cx.quit(),
    }
}
