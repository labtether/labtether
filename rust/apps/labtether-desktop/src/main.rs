//! Thin GPUI entry point for the LabTether desktop application.

// Without this Windows opens a black console window behind the app.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use gpui::{App, AppContext, QuitMode, TitlebarOptions, WindowOptions, px, size};
use labtether_ui_desktop::keybindings::register_keybindings;
use labtether_ui_desktop::{
    DesktopShell, Environment, HubStore, IconAssets, MIN_WIDTH, Startup, warm_startup,
};

const VERSION: &str = match option_env!("LABTETHER_DESKTOP_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

const MIN_HEIGHT: f32 = 600.0;

fn version_flag_requested(args: &[String]) -> bool {
    args.len() == 1 && matches!(args[0].as_str(), "--version" | "-V")
}

fn window_options() -> WindowOptions {
    WindowOptions {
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
            let opening = cx.open_window(window_options(), |window, cx| {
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
