//! The menu bar of macOS. macOS gives an app no Cmd+Q, Cmd+W, Cmd+H or Cmd+M of its own: they
//! come with the entries of these menus.
//!
//! The window gets each key first, so Remote View still sends Cmd+Q and Cmd+W to the device.

use gpui::{App, KeyBinding, Menu, MenuItem, Window, actions};
use labtether_ui_desktop::keybindings::{
    RefreshHub, ShowAlerts, ShowDashboard, ShowDevices, ShowSettings, ToggleCommandPalette,
};

actions!(
    labtether_mac,
    [Quit, Hide, HideOthers, ShowAll, CloseWindow, Minimize, Zoom]
);

/// Call once, after the shortcuts of the app are registered: each entry shows its keys.
pub fn set(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &CloseWindow, cx| in_window(cx, |window| window.remove_window()));
    cx.on_action(|_: &Minimize, cx| in_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_window(cx, |window| window.zoom_window()));
    cx.set_menus([
        Menu::new("LabTether").items([
            MenuItem::action("Settings\u{2026}", ShowSettings),
            MenuItem::separator(),
            MenuItem::action("Hide LabTether", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit LabTether", Quit),
        ]),
        Menu::new("View").items([
            MenuItem::action("Search", ToggleCommandPalette),
            MenuItem::action("Refresh", RefreshHub),
            MenuItem::separator(),
            MenuItem::action("Dashboard", ShowDashboard),
            MenuItem::action("Alerts", ShowAlerts),
            MenuItem::action("Devices", ShowDevices),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::action("Close Window", CloseWindow),
        ]),
    ]);
}

/// After the key itself is dealt with: the window is busy until then.
fn in_window(cx: &mut App, work: fn(&mut Window)) {
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window() {
            window.update(cx, |_, window, _| work(window)).ok();
        }
    });
}
