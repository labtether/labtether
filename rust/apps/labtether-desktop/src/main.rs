//! Thin GPUI entry point for the LabTether desktop application.

// Without this Windows opens a black console window behind the app.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "macos")]
mod mac_menu;

use gpui::{
    App, AppContext, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use labtether_ui_desktop::keybindings::register_keybindings;
use labtether_ui_desktop::{
    DesktopShell, Environment, HubStore, IconAssets, MIN_WIDTH, Startup, warm_startup,
};

const VERSION: &str = match option_env!("LABTETHER_DESKTOP_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

const MIN_HEIGHT: f32 = 600.0;
/// The size on a large screen.
const WIDTH: f32 = 1536.0;
const HEIGHT: f32 = 1095.0;
/// The frame and the title bar, which Windows adds around the size that we ask for.
const FRAME: f32 = 48.0;

fn version_flag_requested(args: &[String]) -> bool {
    args.len() == 1 && matches!(args[0].as_str(), "--version" | "-V")
}

/// In the middle of the screen and never larger than it, without the taskbar.
fn window_bounds(cx: &App) -> WindowBounds {
    let (mut width, mut height) = (px(WIDTH), px(HEIGHT));
    if let Some(screen) = cx.primary_display() {
        let room = screen.visible_bounds().size;
        width = width.min(room.width - px(FRAME)).max(px(MIN_WIDTH));
        height = height.min(room.height - px(FRAME)).max(px(MIN_HEIGHT));
    }
    WindowBounds::Windowed(Bounds::centered(None, size(width, height), cx))
}

fn window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(window_bounds(cx)),
        titlebar: Some(TitlebarOptions {
            title: Some("LabTether".into()),
            ..Default::default()
        }),
        window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
        ..Default::default()
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if version_flag_requested(&args) {
        println!("labtether-desktop {VERSION}");
        return;
    }
    #[cfg(target_os = "macos")]
    gpui_platform_macos::start_first();
    #[cfg(target_os = "linux")]
    gpui_renderer_wgpu::made_ahead::make_ahead();
    #[cfg(target_os = "windows")]
    gpui_platform_windows::start_early();

    let environment = Environment::read();
    let store = HubStore::for_this_user();
    warm_startup(environment.clone(), store.clone());
    let startup = Startup {
        environment,
        store,
        version: VERSION.to_owned(),
    };
    gpui_platform::application()
        .with_assets(IconAssets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            register_keybindings(cx);
            #[cfg(target_os = "macos")]
            mac_menu::set(cx);
            let opening = cx.open_window(window_options(cx), |window, cx| {
                cx.new(|cx| DesktopShell::open(startup, window, cx))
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
