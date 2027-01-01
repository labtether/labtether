//! The light or the dark theme: the one of the system, or the one a person chose.

use gpui::{Context, Window, WindowAppearance};
use labtether_ui_kit::use_light_theme;

use crate::DesktopShell;

/// GPUI says "light" on Linux even when the desktop does not say anything.
pub(crate) const FOLLOWS_SYSTEM: bool = cfg!(any(
    target_os = "macos",
    target_os = "windows",
    target_family = "wasm"
));

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    /// The ones that a person can choose here.
    pub(crate) const CHOICES: &'static [Self] = if FOLLOWS_SYSTEM {
        &[Self::System, Self::Light, Self::Dark]
    } else {
        &[Self::Light, Self::Dark]
    };

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// The word that is saved.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub(crate) fn parse(word: &str) -> Self {
        match word.trim() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    /// What macOS draws the title bar with. The other systems take no notice.
    const fn title_bar(self) -> Option<WindowAppearance> {
        match self {
            Self::System => None,
            Self::Light => Some(WindowAppearance::Light),
            Self::Dark => Some(WindowAppearance::Dark),
        }
    }

    fn is_light(self, window: &Window) -> bool {
        match self {
            Self::Light => true,
            Self::Dark => false,
            Self::System => {
                FOLLOWS_SYSTEM
                    && matches!(
                        window.appearance(),
                        WindowAppearance::Light | WindowAppearance::VibrantLight
                    )
            }
        }
    }
}

impl DesktopShell {
    /// Whether the app is light now.
    pub(crate) fn is_light(&self, window: &Window) -> bool {
        self.appearance.is_light(window)
    }

    /// Draws with the chosen theme from now on.
    pub(crate) fn follow_appearance(&self, window: &Window) {
        use_light_theme(self.is_light(window));
    }

    /// Takes what was saved on this computer.
    pub(crate) fn use_appearance(
        &mut self,
        appearance: Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.appearance = appearance;
        cx.set_window_appearance(appearance.title_bar());
        self.follow_appearance(window);
        cx.notify();
    }

    /// Changes the theme, and keeps it for the next start.
    pub(crate) fn choose_appearance(
        &mut self,
        appearance: Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.use_appearance(appearance, window, cx);
        #[cfg(target_family = "wasm")]
        crate::web::save_appearance(appearance);
        #[cfg(not(target_family = "wasm"))]
        if let Some(store) = self.store.clone() {
            use gpui::AppContext;
            cx.background_spawn(async move { store.save_appearance(appearance) })
                .detach();
        }
    }
}
