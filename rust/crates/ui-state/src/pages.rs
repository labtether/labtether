//! The pages of the app and their order in the sidebar.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    Devices,
    Topology,
    Services,
    Containers,
    Terminal,
    Files,
    RemoteView,
    Logs,
    Alerts,
    Actions,
    Webhooks,
    Schedules,
    Groups,
    Health,
    Users,
    Security,
    AuditLog,
    Settings,
}

/// One entry of the sidebar. With more than one page, the pages are tabs below its title.
#[derive(Debug, PartialEq, Eq)]
pub struct Section {
    pub title: &'static str,
    pub pages: &'static [Page],
}

const fn section(title: &'static str, pages: &'static [Page]) -> Section {
    Section { title, pages }
}

impl Page {
    /// The sidebar, top to bottom. There is a space between two blocks, and the last block stands
    /// at the bottom.
    pub const SIDEBAR: [&'static [Section]; 3] = [
        &[
            section("Dashboard", &[Page::Dashboard]),
            section("Devices", &[Page::Devices]),
            section("Topology", &[Page::Topology]),
            section("Services", &[Page::Services]),
            section("Containers", &[Page::Containers]),
            section("Alerts", &[Page::Alerts]),
            section(
                "Automations",
                &[Page::Actions, Page::Schedules, Page::Webhooks],
            ),
            section("Logs", &[Page::Logs]),
        ],
        &[
            section("Terminal", &[Page::Terminal]),
            section("Files", &[Page::Files]),
            section("Remote View", &[Page::RemoteView]),
        ],
        &[section(
            "Settings",
            &[
                Page::Settings,
                Page::Users,
                Page::Groups,
                Page::Security,
                Page::Health,
                Page::AuditLog,
            ],
        )],
    ];

    /// The entry of the sidebar that leads to this page.
    pub fn section(self) -> &'static Section {
        Self::SIDEBAR
            .into_iter()
            .flatten()
            .find(|section| section.pages.contains(&self))
            .unwrap_or(&Self::SIDEBAR[0][0])
    }

    pub const ALL: [Page; 19] = [
        Page::Dashboard,
        Page::Devices,
        Page::Topology,
        Page::Services,
        Page::Containers,
        Page::Terminal,
        Page::Files,
        Page::RemoteView,
        Page::Logs,
        Page::Alerts,
        Page::Actions,
        Page::Webhooks,
        Page::Schedules,
        Page::Groups,
        Page::Health,
        Page::Users,
        Page::Security,
        Page::AuditLog,
        Page::Settings,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Page::Dashboard => "Dashboard",
            Page::Devices => "Devices",
            Page::Topology => "Topology",
            Page::Services => "Services",
            Page::Containers => "Containers",
            Page::Terminal => "Terminal",
            Page::Files => "Files",
            Page::RemoteView => "Remote View",
            Page::Logs => "Logs",
            Page::Alerts => "Alerts",
            Page::Actions => "Actions",
            Page::Webhooks => "Webhooks",
            Page::Schedules => "Schedules",
            Page::Groups => "Groups",
            Page::Health => "Health",
            Page::Users => "Users",
            Page::Security => "Security",
            Page::AuditLog => "Audit Log",
            Page::Settings => "Settings",
        }
    }

    /// Name used in element ids, such as `nav-audit-log`.
    pub const fn slug(self) -> &'static str {
        match self {
            Page::Dashboard => "dashboard",
            Page::Devices => "devices",
            Page::Topology => "topology",
            Page::Services => "services",
            Page::Containers => "containers",
            Page::Terminal => "terminal",
            Page::Files => "files",
            Page::RemoteView => "remote-view",
            Page::Logs => "logs",
            Page::Alerts => "alerts",
            Page::Actions => "actions",
            Page::Webhooks => "webhooks",
            Page::Schedules => "schedules",
            Page::Groups => "groups",
            Page::Health => "health",
            Page::Users => "users",
            Page::Security => "security",
            Page::AuditLog => "audit-log",
            Page::Settings => "settings",
        }
    }
}
