//! Line icons. Each is drawn in the colour of the text around it.

use gpui::{Hsla, IntoElement, Styled, px, svg};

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
    Plus,
}

impl Icon {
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
            Self::Plus => icon_svg!(r#"<path d="M12 5v14M5 12h14"/>"#),
        }
    }
}

/// An icon at `size` pixels.
pub fn icon(icon: Icon, size: f32, color: Hsla) -> impl IntoElement {
    svg()
        .data(icon.svg().as_bytes())
        .size(px(size))
        .flex_none()
        .text_color(color)
}
