//! Keyboard shortcuts. The main key is Cmd on macOS and Ctrl everywhere else.

use gpui::{App, KeyBinding, actions};

/// Key context of the whole window.
pub const KEY_CONTEXT: &str = "LabTetherShell";
/// Key context of the search palette.
pub(crate) const PALETTE_CONTEXT: &str = "LtPalette";
/// Key context of the connection form. Enter in one of its fields sends it.
pub(crate) const CONNECT_CONTEXT: &str = "LtConnectForm";
/// Key context of every other form. Enter in one of its fields sends it.
pub(crate) const FORM_CONTEXT: &str = "LtForm";

/// The search shortcut as the search field shows it.
pub(crate) const SEARCH_HINT: &str = if cfg!(target_os = "macos") {
    "\u{2318}K"
} else {
    "Ctrl K"
};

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

pub fn default_keybindings() -> Vec<KeyBinding> {
    // `KeyBinding::new` does not take GPUI's `secondary-` prefix.
    let main = |on_mac: &'static str, elsewhere: &'static str| {
        if cfg!(target_os = "macos") {
            on_mac
        } else {
            elsewhere
        }
    };
    let window = Some(KEY_CONTEXT);
    let palette = Some(PALETTE_CONTEXT);
    vec![
        KeyBinding::new(main("cmd-k", "ctrl-k"), ToggleCommandPalette, window),
        KeyBinding::new(main("cmd-r", "ctrl-r"), RefreshHub, window),
        KeyBinding::new(main("cmd-1", "ctrl-1"), ShowDashboard, window),
        KeyBinding::new(main("cmd-2", "ctrl-2"), ShowAlerts, window),
        KeyBinding::new(main("cmd-3", "ctrl-3"), ShowDevices, window),
        KeyBinding::new(main("cmd-,", "ctrl-,"), ShowSettings, window),
        KeyBinding::new(main("cmd-f", "ctrl-f"), FocusFilter, window),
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
    ]
}

/// Registers the shortcuts, and the keys of the text fields. Call once when the app starts.
pub fn register_keybindings(cx: &mut App) {
    labtether_ui_kit::bind_text_input_keys(cx);
    labtether_ui_kit::bind_menu_keys(cx);
    cx.bind_keys(default_keybindings());
    let terminal = crate::terminal::key_bindings(cx);
    cx.bind_keys(terminal);
}
