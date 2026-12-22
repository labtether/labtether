//! Keyboard shortcuts. The main key is Cmd on macOS and Ctrl everywhere else.
//!
//! A browser keeps its own shortcuts, such as Ctrl+F, Ctrl+R and the numbers of its tabs. What
//! they do is not lost: a reload stays on the page, and the search finds every page.

use gpui::{App, KeyBinding, actions};

/// Key context of the whole window.
pub const KEY_CONTEXT: &str = "LabTetherShell";
/// Key context of the search palette.
pub(crate) const PALETTE_CONTEXT: &str = "LtPalette";
/// Key context of the connection form. Enter in one of its fields sends it.
pub(crate) const CONNECT_CONTEXT: &str = "LtConnectForm";
/// Key context of every other form. Enter in one of its fields sends it.
pub(crate) const FORM_CONTEXT: &str = "LtForm";

/// The main key as the app writes it, in front of the other one.
fn main_key(cx: &App) -> &'static str {
    if cx.platform_info().is_mac() {
        "\u{2318}"
    } else {
        "Ctrl "
    }
}

/// The search shortcut as the search field shows it.
pub(crate) fn search_hint(cx: &App) -> String {
    format!("{}K", main_key(cx))
}

/// What Settings lists: what a shortcut does, and its keys.
pub(crate) fn shortcut_list(cx: &App) -> Vec<(&'static str, String)> {
    let main = |key| format!("{}{key}", main_key(cx));
    let mut list = vec![("Search", main("K"))];
    if IN_BROWSER {
        list.push(("Filter this page", "/".to_owned()));
    } else {
        list.extend([
            ("Filter this page", main("F")),
            ("Refresh", main("R")),
            ("Dashboard", main("1")),
            ("Alerts", main("2")),
            ("Devices", main("3")),
            ("Settings", main(",")),
        ]);
    }
    list.push(("Close", "Esc".to_owned()));
    list
}

pub(crate) const IN_BROWSER: bool = cfg!(target_family = "wasm");

actions!(
    labtether,
    [
        /// Opens the search palette, or closes it.
        ToggleCommandPalette,
        /// Closes the palette, the dialog or the detail panel, whichever is on top.
        Dismiss,
        /// Asks the Hub for everything again.
        RefreshHub,
        ShowDashboard,
        ShowAlerts,
        ShowDevices,
        ShowSettings,
        /// Puts the keyboard in the filter field of the page.
        FocusFilter,
        FocusNext,
        FocusPrevious,
        PaletteUp,
        PaletteDown,
        PaletteConfirm,
        SubmitConnection,
        SubmitForm,
    ]
);

pub(crate) fn default_keybindings(mac: bool) -> Vec<KeyBinding> {
    // `KeyBinding::new` does not take GPUI's `secondary-` prefix.
    let main = |on_mac: &'static str, elsewhere: &'static str| {
        if mac { on_mac } else { elsewhere }
    };
    let window = Some(KEY_CONTEXT);
    let palette = Some(PALETTE_CONTEXT);
    let mut keys = vec![
        KeyBinding::new(main("cmd-k", "ctrl-k"), ToggleCommandPalette, window),
        KeyBinding::new("escape", Dismiss, window),
        KeyBinding::new("tab", FocusNext, window),
        KeyBinding::new("shift-tab", FocusPrevious, window),
        KeyBinding::new("up", PaletteUp, palette),
        KeyBinding::new("down", PaletteDown, palette),
        KeyBinding::new("enter", PaletteConfirm, palette),
        KeyBinding::new(
            "enter",
            SubmitConnection,
            Some("LtConnectForm > LtTextInput"),
        ),
        KeyBinding::new("enter", SubmitForm, Some("LtForm > LtTextInput")),
    ];
    if IN_BROWSER {
        let not_typing = Some("LabTetherShell && !LtTextInput");
        keys.push(KeyBinding::new("/", FocusFilter, not_typing));
    } else {
        keys.extend([
            KeyBinding::new(main("cmd-r", "ctrl-r"), RefreshHub, window),
            KeyBinding::new(main("cmd-1", "ctrl-1"), ShowDashboard, window),
            KeyBinding::new(main("cmd-2", "ctrl-2"), ShowAlerts, window),
            KeyBinding::new(main("cmd-3", "ctrl-3"), ShowDevices, window),
            KeyBinding::new(main("cmd-,", "ctrl-,"), ShowSettings, window),
            KeyBinding::new(main("cmd-f", "ctrl-f"), FocusFilter, window),
        ]);
    }
    keys
}

/// Registers the shortcuts, and the keys of the text fields. Call once when the app starts.
pub fn register_keybindings(cx: &mut App) {
    labtether_ui_kit::bind_text_input_keys(cx);
    labtether_ui_kit::bind_menu_keys(cx);
    let mac = cx.platform_info().is_mac();
    cx.bind_keys(default_keybindings(mac));
    let terminal = crate::terminal::key_bindings(cx);
    cx.bind_keys(terminal);
}
