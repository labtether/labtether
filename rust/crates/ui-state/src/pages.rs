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

/// A block of pages in the sidebar.
pub struct PageGroup {
    /// `None` for the first block, which needs no heading.
    pub title: Option<&'static str>,
    pub pages: &'static [Page],
}

impl Page {
    /// The sidebar, top to bottom.
    pub const GROUPS: [PageGroup; 6] = [
        PageGroup {
            title: None,
            pages: &[Page::Dashboard, Page::Alerts],
        },
        PageGroup {
            title: Some("Infrastructure"),
            pages: &[
                Page::Devices,
                Page::Services,
                Page::Containers,
                Page::Topology,
                Page::Groups,
            ],
        },
        PageGroup {
            title: Some("Access"),
            pages: &[Page::Terminal, Page::Files, Page::RemoteView],
        },
        PageGroup {
            title: Some("Monitoring"),
            pages: &[Page::Logs, Page::Health],
        },
        PageGroup {
            title: Some("Automation"),
            pages: &[Page::Actions, Page::Schedules, Page::Webhooks],
        },
        PageGroup {
            title: Some("Admin"),
            pages: &[Page::Users, Page::Security, Page::AuditLog, Page::Settings],
        },
    ];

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
