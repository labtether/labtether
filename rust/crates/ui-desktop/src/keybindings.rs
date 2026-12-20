//! Global GPUI keyboard actions and default keybindings for `DesktopShell`.

use gpui::{App, KeyBinding, actions};
use labtether_ui_state::Page;

/// Key context applied to the root element of `DesktopShell`.
pub const KEY_CONTEXT: &str = "LabTetherShell";

actions!(
    labtether,
    [
        /// Opens or closes the command palette overlay.
        ToggleCommandPalette,
        /// Closes the active overlay or dismisses the command palette.
        DismissOverlay,
        /// Requests a Hub sync refresh.
        RefreshHub,
        /// Navigates to the Dashboard page.
        FocusDashboard,
        /// Navigates to the Devices page.
        FocusDevices,
        /// Navigates to the Alerts page.
        FocusAlerts,
        /// Navigates to the Terminal page.
        FocusTerminal,
        /// Navigates to the Logs page.
        FocusLogs,
        /// Navigates to the Settings page.
        FocusSettings,
        /// Moves the command palette highlight up one row.
        PaletteMoveUp,
        /// Moves the command palette highlight down one row.
        PaletteMoveDown,
        /// Confirms the highlighted command palette entry.
        PaletteConfirm,
    ]
);

/// Returns the default desktop keybindings scoped to [`KEY_CONTEXT`].
///
/// Uses explicit `cmd-*` and `ctrl-*` bindings because GPUI 0.3.0's
/// `KeyBinding::new` calls `Keystroke::parse` without an OS and rejects
/// `secondary-` outside `KeyBinding::load(..., cx)`. Uses `","` rather than
/// `"comma"` because GPUI 0.3.0 platform backends emit `","` and
/// `Keystroke::parse` does not alias `"comma"`.
pub fn default_keybindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-k", ToggleCommandPalette, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-k", ToggleCommandPalette, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", DismissOverlay, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-r", RefreshHub, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-r", RefreshHub, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-1", FocusDashboard, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-1", FocusDashboard, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-2", FocusDevices, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-2", FocusDevices, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-3", FocusAlerts, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-3", FocusAlerts, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-4", FocusTerminal, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-4", FocusTerminal, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-5", FocusLogs, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-5", FocusLogs, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-,", FocusSettings, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-,", FocusSettings, Some(KEY_CONTEXT)),
        KeyBinding::new("up", PaletteMoveUp, Some(KEY_CONTEXT)),
        KeyBinding::new("down", PaletteMoveDown, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", PaletteConfirm, Some(KEY_CONTEXT)),
    ]
}

/// Registers LabTether's default shell keybindings on the GPUI application.
pub fn register_keybindings(cx: &mut App) {
    cx.bind_keys(default_keybindings());
}

/// Maps numeric navigation shortcut indices `1..=6` to their target page.
pub fn page_for_shortcut_index(index: u8) -> Option<Page> {
    match index {
        1 => Some(Page::Dashboard),
        2 => Some(Page::Devices),
        3 => Some(Page::Alerts),
        4 => Some(Page::Terminal),
        5 => Some(Page::Logs),
        6 => Some(Page::Settings),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Action, KeyContext, Keystroke, TestAppContext};
    use labtether_ui_state::Page;

    use super::{
        DismissOverlay, FocusAlerts, FocusDashboard, FocusDevices, FocusLogs, FocusSettings,
        FocusTerminal, KEY_CONTEXT, PaletteConfirm, PaletteMoveDown, PaletteMoveUp, RefreshHub,
        ToggleCommandPalette, default_keybindings, page_for_shortcut_index, register_keybindings,
    };

    /// Risk: drifted shortcut-index mapping routes keyboard navigation to the
    /// wrong page or fails to reject out-of-range indices.
    #[test]
    fn page_for_shortcut_index_maps_supported_slots() {
        let expected = [
            (1, Page::Dashboard),
            (2, Page::Devices),
            (3, Page::Alerts),
            (4, Page::Terminal),
            (5, Page::Logs),
            (6, Page::Settings),
        ];
        for (index, page) in expected {
            assert_eq!(page_for_shortcut_index(index), Some(page));
        }
        assert_eq!(page_for_shortcut_index(0), None);
        assert_eq!(page_for_shortcut_index(7), None);
        assert_eq!(page_for_shortcut_index(u8::MAX), None);
    }

    /// Risk: invalid keystroke syntax panics on registration, missing bindings
    /// break keyboard navigation, or unscoped bindings leak outside `LabTetherShell`.
    #[gpui::test]
    fn register_keybindings_binds_all_shell_shortcuts_in_context(cx: &mut TestAppContext) {
        let expected: [(&'static str, &'static str); 20] = [
            ("cmd-k", ToggleCommandPalette::name_for_type()),
            ("ctrl-k", ToggleCommandPalette::name_for_type()),
            ("escape", DismissOverlay::name_for_type()),
            ("cmd-r", RefreshHub::name_for_type()),
            ("ctrl-r", RefreshHub::name_for_type()),
            ("cmd-1", FocusDashboard::name_for_type()),
            ("ctrl-1", FocusDashboard::name_for_type()),
            ("cmd-2", FocusDevices::name_for_type()),
            ("ctrl-2", FocusDevices::name_for_type()),
            ("cmd-3", FocusAlerts::name_for_type()),
            ("ctrl-3", FocusAlerts::name_for_type()),
            ("cmd-4", FocusTerminal::name_for_type()),
            ("ctrl-4", FocusTerminal::name_for_type()),
            ("cmd-5", FocusLogs::name_for_type()),
            ("ctrl-5", FocusLogs::name_for_type()),
            ("cmd-,", FocusSettings::name_for_type()),
            ("ctrl-,", FocusSettings::name_for_type()),
            ("up", PaletteMoveUp::name_for_type()),
            ("down", PaletteMoveDown::name_for_type()),
            ("enter", PaletteConfirm::name_for_type()),
        ];

        let bindings = default_keybindings();
        assert_eq!(bindings.len(), expected.len());
        assert!(
            bindings.iter().all(|binding| binding.predicate().is_some()),
            "every shell binding must be scoped to a key context"
        );

        cx.update(register_keybindings);

        let context = KeyContext::parse(KEY_CONTEXT).expect("valid key context");
        cx.read(|cx| {
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            assert_eq!(keymap.bindings().len(), expected.len());

            for (spec, action_name) in expected {
                let stroke = Keystroke::parse(spec).expect("valid keystroke");
                let (matched, pending) = keymap.bindings_for_input(
                    std::slice::from_ref(&stroke),
                    std::slice::from_ref(&context),
                );
                assert!(!pending, "unexpected chord prefix for `{spec}`");
                assert_eq!(
                    matched.len(),
                    1,
                    "expected one `{KEY_CONTEXT}` binding for `{spec}`"
                );
                assert_eq!(matched[0].action().name(), action_name);

                let (outside, _) = keymap.bindings_for_input(&[stroke], &[]);
                assert!(
                    outside.is_empty(),
                    "binding for `{spec}` leaked outside `{KEY_CONTEXT}`"
                );
            }
        });
    }
}
