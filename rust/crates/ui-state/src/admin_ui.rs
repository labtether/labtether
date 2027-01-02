//! Users, keys, encryption status and the audit log.

use std::collections::BTreeSet;

use labtether_client_core::agent_updates::AgentUpdates;
use labtether_client_core::connections::ConnectionRecord;
use labtether_client_core::consoles::ConsoleRecord;
use labtether_client_core::recordings::RecordingList;
use labtether_client_core::sso::SsoSettings;
use labtether_client_core::tailscale::TailscaleStatus;
use labtether_client_core::two_factor::{SessionSummary, TwoFactorStatus};

use crate::rows::{RowFilter, Rows};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserItem {
    pub id: String,
    pub username: String,
    pub role: String,
    /// How the person signs in, such as "local".
    pub sign_in: String,
    pub created_unix: Option<i64>,
    pub disabled: bool,
    /// The account has no password, so nobody can sign in with it.
    pub no_password: bool,
    pub two_factor: bool,
}

impl UserItem {
    fn is_working_admin(&self) -> bool {
        self.role == "admin" && !self.disabled && !self.no_password
    }

    /// Their password and role are at the sign-in provider.
    pub fn uses_sso(&self) -> bool {
        matches!(
            self.sign_in.trim().to_ascii_lowercase().as_str(),
            "oidc" | "sso"
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApiKeyItem {
    pub id: String,
    pub name: String,
    pub role: String,
    pub created_unix: Option<i64>,
    pub expires_unix: Option<i64>,
    pub revoked: bool,
    pub last_used_unix: Option<i64>,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrollmentTokenItem {
    pub id: String,
    pub label: String,
    pub expires_unix: i64,
    pub used_unix: Option<i64>,
    /// Name of the device that used it.
    pub used_by: Option<String>,
    pub revoked: bool,
}

impl EnrollmentTokenItem {
    /// Whether a new device can still use it.
    pub const fn is_open(&self, now_unix: i64) -> bool {
        !self.revoked && self.used_unix.is_none() && self.expires_unix > now_unix
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityPosture {
    pub pq_tls_enabled: bool,
    pub strict_pq_enforced: bool,
    pub key_exchange_group: String,
    pub at_rest_cipher: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditOutcome {
    Allowed,
    Denied,
    Failed,
}

impl AuditOutcome {
    /// `None` for anything the Hub does not say in words this app knows. An audit log must not
    /// make up an approval.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "allowed" | "allow" | "approved" | "applied" | "success" | "succeeded" | "ok" => {
                Some(Self::Allowed)
            }
            "denied" | "deny" | "rejected" | "blocked" | "forbidden" | "unauthorized"
            | "refused" => Some(Self::Denied),
            "failed" | "failure" | "error" | "no answer" | "not sent" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AuditFilter {
    #[default]
    All,
    Denied,
    Failed,
}

impl AuditFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::Denied, Self::Failed];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Denied => "Denied",
            Self::Failed => "Failed",
        }
    }
}

impl RowFilter<AuditLogItem> for AuditFilter {
    fn shows(&self, entry: &AuditLogItem) -> bool {
        match self {
            Self::All => true,
            Self::Denied => entry.outcome == Some(AuditOutcome::Denied),
            Self::Failed => entry.outcome == Some(AuditOutcome::Failed),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLogItem {
    pub id: String,
    pub timestamp_unix: i64,
    /// Empty when the Hub itself did it.
    pub actor: String,
    /// The Hub's event code, such as "alert.ack". Pages show it as a sentence.
    pub event: String,
    /// Mostly an ID.
    pub target: String,
    pub outcome: Option<AuditOutcome>,
    /// The name of the target, what was asked, or why it failed. That depends on the event.
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminUiState {
    pub users: Vec<UserItem>,
    pub api_keys: Vec<ApiKeyItem>,
    pub enrollment_tokens: Vec<EnrollmentTokenItem>,
    /// `None` until the Hub has answered.
    pub security_posture: Option<SecurityPosture>,
    pub audit_logs: Rows<AuditLogItem, AuditFilter>,
    /// SHA-256 of the CA that the Hub made for itself.
    pub ca_fingerprint: Option<String>,
    /// Whether anybody has an account on the Hub. Only the Hub's API token gets to know.
    pub account_exists: Option<bool>,
    /// IDs of the devices with access of their own, which can be revoked.
    pub devices_with_access: BTreeSet<String>,
    /// The servers that the Hub asks for devices and storage, by name. Only for admins.
    pub connections: Vec<ConnectionRecord>,
    /// IPMI 2.0 SOL and local hardware serial consoles, by name.
    pub consoles: Vec<ConsoleRecord>,
    /// Of the person who uses the app. `None` with an API token or key.
    pub two_factor: Option<TwoFactorStatus>,
    /// The person's own sign-ins.
    pub sessions: Vec<SessionSummary>,
    pub single_sign_on: Option<SsoSettings>,
    /// Live Tailscale LocalAPI and Serve/Funnel status. `None` until the Hub has answered.
    pub tailscale: Option<TailscaleStatus>,
    /// `None` until the Hub has answered.
    pub agent_updates: Option<AgentUpdates>,
    /// `None` until the Hub has answered.
    pub recordings: Option<RecordingList>,
    /// Whether the Audit Log page shows them.
    pub recordings_on_screen: bool,
}

impl AdminUiState {
    /// Whether nobody else could manage the Hub without this user.
    pub fn is_last_admin(&self, user_id: &str) -> bool {
        let others = self.users.iter().filter(|user| user.id != user_id);
        !others.into_iter().any(UserItem::is_working_admin)
    }

    pub fn set_users(&mut self, mut users: Vec<UserItem>) {
        users.sort_by(|a, b| (&a.username, &a.id).cmp(&(&b.username, &b.id)));
        self.users = users;
    }

    /// The one of this app first, then the newest.
    pub fn set_sessions(&mut self, mut sessions: Vec<SessionSummary>) {
        sessions.sort_by(|a, b| {
            (b.current, b.created_unix, &b.id).cmp(&(a.current, a.created_unix, &a.id))
        });
        self.sessions = sessions;
    }

    /// Working keys first, then by name.
    pub fn set_api_keys(&mut self, mut keys: Vec<ApiKeyItem>) {
        keys.sort_by(|a, b| (a.revoked, &a.name, &a.id).cmp(&(b.revoked, &b.name, &b.id)));
        self.api_keys = keys;
    }

    /// Unused tokens first, then the ones that last longest.
    pub fn set_enrollment_tokens(&mut self, mut tokens: Vec<EnrollmentTokenItem>) {
        tokens.sort_by(|a, b| {
            let closed = |token: &EnrollmentTokenItem| token.revoked || token.used_unix.is_some();
            closed(a)
                .cmp(&closed(b))
                .then_with(|| b.expires_unix.cmp(&a.expires_unix))
                .then_with(|| a.id.cmp(&b.id))
        });
        self.enrollment_tokens = tokens;
    }

    /// Newest first.
    pub fn set_audit_logs(&mut self, mut logs: Vec<AuditLogItem>) {
        logs.sort_by(|a, b| {
            b.timestamp_unix
                .cmp(&a.timestamp_unix)
                .then_with(|| a.id.cmp(&b.id))
        });
        self.audit_logs.set_items(logs);
    }
}

#[cfg(test)]
mod tests {
    use super::{AuditOutcome, EnrollmentTokenItem};

    /// Risk: the audit log shows an approval that nobody gave, or hides a refusal as a fault.
    #[test]
    fn audit_outcomes_are_never_guessed() {
        assert_eq!(AuditOutcome::parse(""), None);
        assert_eq!(AuditOutcome::parse("recorded"), None);
        assert_eq!(AuditOutcome::parse("denied"), Some(AuditOutcome::Denied));
        assert_eq!(AuditOutcome::parse("refused"), Some(AuditOutcome::Denied));
        assert_eq!(AuditOutcome::parse("error"), Some(AuditOutcome::Failed));
        assert_eq!(AuditOutcome::parse("no answer"), Some(AuditOutcome::Failed));
    }

    /// Risk: an expired or used token looks as if a new device could still join with it.
    #[test]
    fn only_an_unused_token_in_date_is_open() {
        let token = EnrollmentTokenItem {
            id: "t1".to_owned(),
            label: "rack-a".to_owned(),
            expires_unix: 100,
            used_unix: None,
            used_by: None,
            revoked: false,
        };
        assert!(token.is_open(99) && !token.is_open(100));
        let used = EnrollmentTokenItem {
            used_unix: Some(50),
            ..token
        };
        assert!(!used.is_open(60));
    }
}
