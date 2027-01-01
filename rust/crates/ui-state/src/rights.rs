//! What the person or key behind the app may do, by the Hub's own rules.
//!
//! This only decides which controls to show. The Hub checks every request itself.

use labtether_client_core::record_edits::RecordKind;

use crate::Page;
use crate::hub_action::HubAction;

/// Areas that an operator and a viewer cannot open at all.
const ADMIN_AREAS: [&str; 8] = [
    "users",
    "credentials",
    "settings",
    "security",
    "api-keys",
    "audit",
    "docker-admin",
    "recordings",
];

/// What is inside a device, which a viewer cannot open.
const OPERATOR_AREAS: [&str; 5] = ["cron", "files", "processes", "remote-view", "terminal"];

/// How the app signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInKind {
    /// The Hub's own API token, which may do everything.
    HubToken,
    /// A person with a name and a password.
    Person,
    ApiKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rights {
    pub user_id: String,
    pub role: String,
    pub kind: SignInKind,
    /// Only an API key has a limit here. `*` means everything the role allows.
    pub scopes: Vec<String>,
}

impl Rights {
    /// Whether the Hub accepts a request that needs `scope`, such as "docker:write".
    pub fn can(&self, scope: &str) -> bool {
        if self.kind == SignInKind::HubToken {
            return true;
        }
        let (area, verb) = scope.split_once(':').unwrap_or((scope, ""));
        let by_role = match self.role.as_str() {
            "admin" => true,
            "operator" => !ADMIN_AREAS.contains(&area),
            _ => verb == "read" && !ADMIN_AREAS.contains(&area) && !OPERATOR_AREAS.contains(&area),
        };
        by_role && (self.kind == SignInKind::Person || self.has_scope(scope, area))
    }

    /// [`Self::can`] for text from inside a device, such as the log of a service, which a viewer
    /// cannot read.
    pub fn can_look_inside(&self, scope: &str) -> bool {
        let is_viewer = !matches!(self.role.as_str(), "admin" | "operator");
        self.can(scope) && (self.kind == SignInKind::HubToken || !is_viewer)
    }

    /// Whether the Hub lets this caller manage users, API keys, Docker hosts and
    /// connections.
    pub fn is_full_admin(&self) -> bool {
        match self.kind {
            SignInKind::HubToken => true,
            SignInKind::Person => self.role == "admin",
            SignInKind::ApiKey => self.role == "admin" && self.scopes.iter().any(|s| s == "*"),
        }
    }

    fn has_scope(&self, scope: &str, area: &str) -> bool {
        self.scopes
            .iter()
            .any(|own| own == "*" || own == scope || own.strip_suffix(":*").unwrap_or(own) == area)
    }

    /// Whether this caller may add and change records of this kind. Commands need the right to
    /// run commands, and a schedule that is on needs the right to run it.
    pub fn may_save(&self, kind: RecordKind) -> bool {
        let all = |scopes: &[&str]| scopes.iter().all(|scope| self.can(scope));
        match kind {
            RecordKind::Action => all(&["actions:write", "shell:run"]),
            RecordKind::Schedule => all(&["schedules:write", "schedules:run"]),
            RecordKind::Webhook => self.can("webhooks:write"),
            RecordKind::Service => self.can("web-services:write"),
            RecordKind::HealthCheck => self.can("services:write"),
            RecordKind::AlertRule => self.can("alerts:write"),
            RecordKind::Link => self.can("topology:write"),
            RecordKind::Connection | RecordKind::Console => self.is_full_admin(),
        }
    }

    /// Whether `page` has something for this caller. A page of which only a part is closed
    /// stays open.
    pub fn may_open(&self, page: Page) -> bool {
        match page {
            Page::Dashboard | Page::Settings => true,
            Page::Devices => self.can("assets:read"),
            Page::Topology => self.can("topology:read"),
            Page::Services => self.can("web-services:read"),
            Page::Containers => self.can("docker:read"),
            Page::Terminal => self.can("terminal:write"),
            Page::Files => self.can("files:read"),
            Page::RemoteView => self.can("remote-view:read"),
            Page::Logs => self.can_look_inside("logs:read"),
            Page::Alerts => self.can("alerts:read") || self.can("incidents:read"),
            Page::Actions => self.can("actions:read"),
            Page::Webhooks => self.can("webhooks:read"),
            Page::Schedules => self.can("schedules:read"),
            Page::Groups => self.can("groups:read"),
            Page::Health => self.can("services:read"),
            Page::Users => self.can("users:read"),
            // Everybody has their own two-factor sign-in and sign-ins there.
            Page::Security => {
                self.kind == SignInKind::Person
                    || self.can("credentials:read")
                    || self.can("security:read")
            }
            Page::AuditLog => self.can("audit:read"),
        }
    }

    pub fn allows(&self, action: &HubAction) -> bool {
        match action {
            HubAction::AcknowledgeAlert(_)
            | HubAction::EndSilence { .. }
            | HubAction::DeleteAlertRule(_) => self.can("alerts:write"),
            HubAction::DeleteService(_) => self.can("web-services:write"),
            HubAction::SetHealthCheckEnabled(..) | HubAction::DeleteHealthCheck(_) => {
                self.can("services:write")
            }
            HubAction::Power(..) | HubAction::Guest(..) => self.can("assets:run"),
            HubAction::Container { .. } => self.can("docker:write"),
            HubAction::Docker(action) => self.can(action.scope()),
            HubAction::RunAction(_) => self.can("actions:run"),
            HubAction::DeleteLink(_) => self.can("topology:write"),
            HubAction::DeleteRecording(_) => self.can("recordings:write"),
            HubAction::DeleteAction(_) => self.can("actions:write"),
            HubAction::RunSchedule(_) | HubAction::SetScheduleEnabled(_, true) => {
                self.can("schedules:run")
            }
            HubAction::SetScheduleEnabled(_, false) | HubAction::DeleteSchedule(_) => {
                self.can("schedules:write")
            }
            HubAction::SetWebhookEnabled(..)
            | HubAction::TestWebhook(_)
            | HubAction::DeleteWebhook(_) => self.can("webhooks:write"),
            HubAction::SetChannelEnabled(..)
            | HubAction::TestChannel(_)
            | HubAction::DeleteChannel(_) => self.can("notifications:write"),
            HubAction::EndGroupWindow { .. } | HubAction::DeleteGroup(_) => {
                self.can("groups:write")
            }
            HubAction::RevokeEnrollmentToken(_) | HubAction::RevokeDeviceAccess(_) => {
                self.can("credentials:write")
            }
            HubAction::RemoveDevice(_)
            | HubAction::SetUserEnabled(..)
            | HubAction::RevokeApiKey(_)
            | HubAction::TestDockerHost(_)
            | HubAction::RemoveDockerHost(_)
            | HubAction::TestConnection(_)
            | HubAction::RemoveConnection(_)
            | HubAction::TestConsole(_)
            | HubAction::RemoveConsole(_) => self.is_full_admin(),
            HubAction::UpdateAgents { .. }
            | HubAction::StopAgentUpdate(_)
            | HubAction::CheckAgentRelease(_) => self.can("updates:run"),
            HubAction::SetAutomaticAgentUpdates(..) => self.can("settings:write"),
            HubAction::SignOut(_) => self.kind == SignInKind::Person,
            HubAction::Device(action) => self.can(action.scope()),
            HubAction::SignIn(action) if action.is_own() => self.kind == SignInKind::Person,
            HubAction::SignIn(_) => self.is_full_admin(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Rights, SignInKind};
    use crate::{DesktopState, Page, PaletteUiEvent};

    fn rights(kind: SignInKind, role: &str, scopes: &[&str]) -> Rights {
        Rights {
            user_id: "u1".to_owned(),
            role: role.to_owned(),
            kind,
            scopes: scopes.iter().map(|&scope| scope.to_owned()).collect(),
        }
    }

    /// Risk: a viewer sees a Stop button that the Hub refuses, or an operator does not see one
    /// that works.
    #[test]
    fn controls_follow_the_role_and_the_scopes_of_a_key() {
        let viewer = rights(SignInKind::Person, "viewer", &["*"]);
        assert!(viewer.can("docker:read") && !viewer.can("docker:write"));
        assert!(!viewer.can("users:read") && !viewer.can("files:read"));
        assert!(viewer.can("logs:read") && !viewer.can_look_inside("logs:read"));
        let operator = rights(SignInKind::Person, "operator", &["*"]);
        assert!(operator.can("docker:write") && operator.can("schedules:run"));
        assert!(operator.can_look_inside("logs:read") && !operator.can_look_inside("users:read"));
        assert!(!operator.can("credentials:write") && !operator.is_full_admin());
        assert!(rights(SignInKind::Person, "admin", &["*"]).is_full_admin());

        let key = rights(SignInKind::ApiKey, "admin", &["docker:*", "alerts:read"]);
        assert!(key.can("docker:write") && key.can("alerts:read"));
        assert!(!key.can("alerts:write") && !key.is_full_admin());
        assert!(rights(SignInKind::HubToken, "", &[]).can("users:write"));
    }

    /// Risk: the sidebar or a tab leads a viewer to a page that says no, or hides the page where
    /// they protect their own account.
    #[test]
    fn the_menu_holds_only_pages_that_open() {
        let mut state = DesktopState::default();
        assert_eq!(state.open_pages(), Page::ALL);

        state.rights = Some(rights(SignInKind::Person, "viewer", &["*"]));
        assert!(state.open_pages_of(Page::Terminal.section()).is_empty());
        assert!(!state.open_pages().contains(&Page::Logs));
        assert_eq!(
            state.open_pages_of(Page::Settings.section()),
            [Page::Settings, Page::Groups, Page::Security, Page::Health]
        );
        state.palette_event(PaletteUiEvent::Open);
        state.palette_event(PaletteUiEvent::SetQuery("terminal".to_owned()));
        assert!(state.palette.entries.is_empty());

        state.rights = Some(rights(SignInKind::Person, "admin", &["*"]));
        assert_eq!(state.open_pages(), Page::ALL);
        state.refresh_palette();
        assert_eq!(state.palette.entries.len(), 1);
        let key = rights(SignInKind::ApiKey, "admin", &["docker:read"]);
        state.rights = Some(key);
        assert_eq!(
            state.open_pages(),
            [Page::Dashboard, Page::Containers, Page::Settings]
        );
    }
}
