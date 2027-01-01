//! Line icons. Each is drawn in the colour of the text around it.
//!
//! Register [`IconAssets`] on the GPUI application via `.with_assets(IconAssets)` so every icon
//! renders through a static asset path with zero per-frame hashing or byte copying.

use std::borrow::Cow;

use gpui::{AssetSource, Hsla, IntoElement, SharedString, Styled, px, svg};

use crate::logos;

macro_rules! icon_svg {
    ($path:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" "#,
            r#"stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
            $path,
            "</svg>"
        )
    };
}

/// The icons the desktop app uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Dashboard,
    Alerts,
    Devices,
    Services,
    Containers,
    Topology,
    Groups,
    Terminal,
    Files,
    RemoteView,
    Logs,
    Health,
    Actions,
    Schedules,
    Webhooks,
    Users,
    Security,
    AuditLog,
    Settings,
    Search,
    Close,
    More,
    Check,
    Refresh,
    File,
    Up,
    Right,
    Down,
    ArrowDown,
    Plus,
    Storage,
    Laptop,
    Board,
    Vm,
    Router,
    Switch,
    Sun,
    Moon,
}

impl Icon {
    pub(crate) const ALL: [Self; 38] = [
        Self::Dashboard,
        Self::Alerts,
        Self::Devices,
        Self::Services,
        Self::Containers,
        Self::Topology,
        Self::Groups,
        Self::Terminal,
        Self::Files,
        Self::RemoteView,
        Self::Logs,
        Self::Health,
        Self::Actions,
        Self::Schedules,
        Self::Webhooks,
        Self::Users,
        Self::Security,
        Self::AuditLog,
        Self::Settings,
        Self::Search,
        Self::Close,
        Self::More,
        Self::Check,
        Self::Refresh,
        Self::File,
        Self::Up,
        Self::Right,
        Self::Down,
        Self::ArrowDown,
        Self::Plus,
        Self::Storage,
        Self::Laptop,
        Self::Board,
        Self::Vm,
        Self::Router,
        Self::Switch,
        Self::Sun,
        Self::Moon,
    ];

    pub(crate) const fn asset_path(self) -> &'static str {
        match self {
            Self::Dashboard => "icons/dashboard.svg",
            Self::Alerts => "icons/alerts.svg",
            Self::Devices => "icons/devices.svg",
            Self::Services => "icons/services.svg",
            Self::Containers => "icons/containers.svg",
            Self::Topology => "icons/topology.svg",
            Self::Groups => "icons/groups.svg",
            Self::Terminal => "icons/terminal.svg",
            Self::Files => "icons/files.svg",
            Self::RemoteView => "icons/remote-view.svg",
            Self::Logs => "icons/logs.svg",
            Self::Health => "icons/health.svg",
            Self::Actions => "icons/actions.svg",
            Self::Schedules => "icons/schedules.svg",
            Self::Webhooks => "icons/webhooks.svg",
            Self::Users => "icons/users.svg",
            Self::Security => "icons/security.svg",
            Self::AuditLog => "icons/audit-log.svg",
            Self::Settings => "icons/settings.svg",
            Self::Search => "icons/search.svg",
            Self::Close => "icons/close.svg",
            Self::More => "icons/more.svg",
            Self::Check => "icons/check.svg",
            Self::Refresh => "icons/refresh.svg",
            Self::File => "icons/file.svg",
            Self::Up => "icons/up.svg",
            Self::Right => "icons/right.svg",
            Self::Down => "icons/down.svg",
            Self::ArrowDown => "icons/arrow-down.svg",
            Self::Plus => "icons/plus.svg",
            Self::Storage => "icons/storage.svg",
            Self::Laptop => "icons/laptop.svg",
            Self::Board => "icons/board.svg",
            Self::Vm => "icons/vm.svg",
            Self::Router => "icons/router.svg",
            Self::Switch => "icons/switch.svg",
            Self::Sun => "icons/sun.svg",
            Self::Moon => "icons/moon.svg",
        }
    }

    fn from_asset_path(path: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|icon| icon.asset_path() == path)
    }

    const fn svg(self) -> &'static str {
        match self {
            Self::Dashboard => icon_svg!(
                r#"<rect x="3" y="3" width="7" height="9" rx="1.5"/><rect x="14" y="3" width="7" height="5" rx="1.5"/><rect x="14" y="12" width="7" height="9" rx="1.5"/><rect x="3" y="16" width="7" height="5" rx="1.5"/>"#
            ),
            Self::Alerts => icon_svg!(
                r#"<path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/>"#
            ),
            Self::Devices => icon_svg!(
                r#"<rect x="3" y="4" width="18" height="7" rx="1.5"/><rect x="3" y="13" width="18" height="7" rx="1.5"/><path d="M7 7.5h.01M7 16.5h.01M11 7.5h6M11 16.5h6"/>"#
            ),
            Self::Services => icon_svg!(
                r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/>"#
            ),
            Self::Containers => icon_svg!(
                r#"<path d="M21 8 12 3 3 8v8l9 5 9-5z"/><path d="m3 8 9 5 9-5M12 13v8"/>"#
            ),
            Self::Topology => icon_svg!(
                r#"<circle cx="6" cy="6" r="2.5"/><circle cx="18" cy="6" r="2.5"/><circle cx="12" cy="18" r="2.5"/><path d="M7.5 8 11 16M16.5 8 13 16"/>"#
            ),
            Self::Groups => icon_svg!(r#"<path d="m12 3 9 5-9 5-9-5z"/><path d="m3 13 9 5 9-5"/>"#),
            Self::Terminal => icon_svg!(r#"<path d="m5 7 5 5-5 5M12 19h7"/>"#),
            Self::Files => icon_svg!(
                r#"<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>"#
            ),
            Self::RemoteView => icon_svg!(
                r#"<rect x="2" y="4" width="20" height="13" rx="2"/><path d="M8 21h8M12 17v4"/>"#
            ),
            Self::Logs => icon_svg!(
                r#"<path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z"/><path d="M14 3v6h6M8 13h8M8 17h5"/>"#
            ),
            Self::Health => icon_svg!(r#"<path d="M3 12h4l3-8 4 16 3-8h4"/>"#),
            Self::Actions => icon_svg!(r#"<path d="M13 2 3 14h9l-1 8 10-12h-9z"/>"#),
            Self::Schedules => {
                icon_svg!(r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#)
            }
            Self::Webhooks => icon_svg!(
                r#"<path d="M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7"/><path d="M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7"/>"#
            ),
            Self::Users => {
                icon_svg!(r#"<circle cx="12" cy="8" r="4"/><path d="M4 21a8 8 0 0 1 16 0"/>"#)
            }
            Self::Security => {
                icon_svg!(r#"<path d="M12 3 4 6v6c0 5 3.5 8 8 9 4.5-1 8-4 8-9V6z"/>"#)
            }
            Self::AuditLog => {
                icon_svg!(r#"<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5M12 7v5l3 2"/>"#)
            }
            Self::Settings => icon_svg!(
                r#"<path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M1 14h6M9 8h6M17 16h6"/>"#
            ),
            Self::Search => {
                icon_svg!(r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/>"#)
            }
            Self::Close => icon_svg!(r#"<path d="M6 6l12 12M18 6 6 18"/>"#),
            Self::More => icon_svg!(
                r#"<circle cx="5" cy="12" r="1" fill="black"/><circle cx="12" cy="12" r="1" fill="black"/><circle cx="19" cy="12" r="1" fill="black"/>"#
            ),
            Self::Check => icon_svg!(r#"<path d="m5 12 5 5 9-10"/>"#),
            Self::Refresh => icon_svg!(
                r#"<path d="M20 11a8 8 0 0 0-14.9-3.9L3 9M4 13a8 8 0 0 0 14.9 3.9L21 15"/><path d="M3 4v5h5M21 20v-5h-5"/>"#
            ),
            Self::File => icon_svg!(
                r#"<path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z"/><path d="M14 3v6h6"/>"#
            ),
            Self::Up => icon_svg!(r#"<path d="M12 19V5M6 11l6-6 6 6"/>"#),
            Self::Right => icon_svg!(r#"<path d="m9 6 6 6-6 6"/>"#),
            Self::Down => icon_svg!(r#"<path d="m7 10 5 5 5-5"/>"#),
            Self::ArrowDown => icon_svg!(r#"<path d="M12 5v14M6 13l6 6 6-6"/>"#),
            Self::Plus => icon_svg!(r#"<path d="M12 5v14M5 12h14"/>"#),
            Self::Storage => icon_svg!(
                r#"<path d="M21 12H3M5.8 5.4 3 12v5a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-5l-2.8-6.6A2 2 0 0 0 16.4 4.2H7.6a2 2 0 0 0-1.8 1.2z"/><path d="M7 15.5h.01M10.5 15.5h.01"/>"#
            ),
            Self::Laptop => icon_svg!(
                r#"<rect x="5" y="5" width="14" height="10" rx="1.5"/><path d="M3 19h18"/>"#
            ),
            Self::Board => icon_svg!(
                r#"<rect x="6" y="6" width="12" height="12" rx="2"/><path d="M10 3v3M14 3v3M10 18v3M14 18v3M3 10h3M3 14h3M18 10h3M18 14h3"/>"#
            ),
            Self::Vm => icon_svg!(
                r#"<rect x="3" y="4.5" width="18" height="15" rx="2"/><path d="M3 9h18M6.5 6.8h.01M9.5 6.8h.01"/>"#
            ),
            Self::Router => icon_svg!(
                r#"<rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 16.5h.01M10.5 16.5h.01M16 13v-3M12.5 6.6a5 5 0 0 1 7 0M14.3 8.5a2.4 2.4 0 0 1 3.4 0"/>"#
            ),
            Self::Switch => icon_svg!(
                r#"<rect x="3" y="7" width="18" height="10" rx="2"/><path d="M7 11v2M10.3 11v2M13.7 11v2M17 11v2"/>"#
            ),
            Self::Sun => icon_svg!(
                r#"<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M4.6 4.6 6 6M18 18l1.4 1.4M2.5 12h2M19.5 12h2M4.6 19.4 6 18M18 6l1.4-1.4"/>"#
            ),
            Self::Moon => icon_svg!(
                r#"<path d="M20.5 14.2A8.5 8.5 0 0 1 9.8 3.5a8.5 8.5 0 1 0 10.7 10.7z"/>"#
            ),
        }
    }
}

/// Static GPUI [`AssetSource`] serving LabTether's built-in line icons and the logos of services.
#[derive(Debug, Clone, Copy, Default)]
pub struct IconAssets;

impl AssetSource for IconAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let icon = Icon::from_asset_path(path).map(|icon| Cow::Borrowed(icon.svg().as_bytes()));
        Ok(icon.or_else(|| logos::load(path)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        if path.is_empty() || path == "icons" {
            Ok(Icon::ALL
                .iter()
                .map(|icon| SharedString::new_static(icon.asset_path()))
                .collect())
        } else {
            Ok(Vec::new())
        }
    }
}

/// An icon at `size` pixels.
pub fn icon(icon: Icon, size: f32, color: Hsla) -> impl IntoElement {
    svg()
        .path(SharedString::new_static(icon.asset_path()))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a newly added icon variant is missing from `IconAssets`, rendering blank in production.
    #[test]
    fn every_icon_loads_from_static_asset_source() {
        for item in Icon::ALL {
            let path = item.asset_path();
            assert_eq!(Icon::from_asset_path(path), Some(item));
            let bytes = IconAssets.load(path).expect("load").expect("present");
            assert!(bytes.starts_with(b"<svg "));
        }
        assert!(
            IconAssets
                .load("icons/missing.svg")
                .expect("load")
                .is_none()
        );
    }
}
