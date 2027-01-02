//! Hub authentication, RBAC roles, password hashing, sessions, and scoped API keys.

mod accounts;
mod old_password;
mod password;
mod service;
mod sign_in;
pub mod sso;
#[cfg(test)]
mod tests;
pub mod totp;

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use password::{
    DERIVED_KEY_LEN, PBKDF2_ITERATIONS, PasswordHash, SALT_LEN, check_new_password,
    hash_new_password, verify_dummy_password,
};
pub use service::{AuthService, extract_api_key_prefix, is_api_key_format};
pub use sign_in::Verified;

/// Default session lifetime in seconds (24 hours).
pub const DEFAULT_SESSION_TTL_SECS: i64 = 24 * 60 * 60;
/// HTTP cookie name used for browser sessions.
pub const SESSION_COOKIE_NAME: &str = "labtether_session";
/// Prefix tag on generated LabTether API keys (`lt_<prefix>_<secret>`).
pub const API_KEY_PREFIX_TAG: &str = "lt_";
/// Owner of API keys made with the Hub API token instead of a person's account.
///
/// It is never stored as an account in [`AuthService`], so nobody can sign in as it.
pub const HUB_KEY_OWNER_ID: &str = "usr-system-admin";
/// Shortest password that a person can choose.
pub const MIN_PASSWORD_CHARS: usize = 8;

const ADMIN_ONLY_CATEGORIES: &[&str] = &[
    "users",
    "credentials",
    "settings",
    "security",
    "api-keys",
    "audit",
    // Who creates a container or a stack chooses its mounts and can take over the host.
    "docker-admin",
    // Everything that anybody had on the screen, passwords too.
    "recordings",
];

/// What is inside a device. A viewer sees how devices are doing, but not their files, their
/// screens or the command lines on them, which can hold passwords.
const OPERATOR_CATEGORIES: &[&str] = &["cron", "files", "processes", "remote-view", "terminal"];

const KNOWN_SCOPE_CATEGORIES: &[&str] = &[
    "assets",
    "files",
    "services",
    "processes",
    "docker",
    "docker-admin",
    "connectors",
    "groups",
    "alerts",
    "shell",
    "network",
    "disks",
    "packages",
    "cron",
    "users",
    "homeassistant",
    "agents",
    "collectors",
    "web-services",
    "webhooks",
    "schedules",
    "actions",
    "events",
    "search",
    "metrics",
    "hub",
    "failover",
    "bulk",
    "terminal",
    "remote-view",
    "dead-letters",
    "logs",
    "credentials",
    "audit",
    "settings",
    "security",
    "api-keys",
    "discovery",
    "topology",
    "updates",
    "incidents",
    "notifications",
    "recordings",
];

/// Errors returned by authentication, password hashing, and RBAC checks.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AuthError {
    #[error("invalid username")]
    InvalidUsername,
    #[error("invalid password: {0}")]
    InvalidPassword(&'static str),
    #[error("invalid password hash format")]
    InvalidPasswordHash,
    #[error("invalid api key name")]
    InvalidKeyName,
    #[error("invalid scopes: {0}")]
    InvalidScopes(String),
    #[error("invalid session duration")]
    InvalidDuration,
    #[error("invalid expiry timestamp")]
    InvalidExpiry,
    #[error("username already exists: {0}")]
    UsernameExists(String),
    #[error("user not found: {0}")]
    UserNotFound(String),
    #[error("session not found")]
    SessionNotFound,
    #[error("api key not found: {0}")]
    ApiKeyNotFound(String),
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("user account is disabled")]
    UserDisabled,
    #[error("session expired")]
    SessionExpired,
    #[error("session revoked")]
    SessionRevoked,
    #[error("api key invalid")]
    InvalidApiKey,
    #[error("api key expired")]
    ApiKeyExpired,
    #[error("api key revoked")]
    ApiKeyRevoked,
    #[error("cryptographic operation failed")]
    CryptoFailed,
    #[error("this is the only admin who can sign in")]
    LastAdmin,
    #[error("an account already exists")]
    AccountExists,
    #[error("auth state lock poisoned")]
    LockPoisoned,
}

/// RBAC role assigned to a Hub user. Ordered from least to most privileged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Operator,
    Admin,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "admin" => Some(Self::Admin),
            "operator" => Some(Self::Operator),
            "viewer" => Some(Self::Viewer),
            _ => None,
        }
    }

    pub fn can_read(self) -> bool {
        true
    }

    pub fn can_operate(self) -> bool {
        matches!(self, Self::Operator | Self::Admin)
    }

    pub fn can_admin(self) -> bool {
        matches!(self, Self::Admin)
    }

    pub fn allows(self, permission: Permission) -> bool {
        match permission {
            Permission::Read => self.can_read(),
            Permission::Operate => self.can_operate(),
            Permission::Admin => self.can_admin(),
        }
    }

    /// Returns whether this role may exercise `required_scope` (independent of API key limits).
    pub fn has_scope(self, required_scope: &str) -> bool {
        let required = required_scope.trim();
        if required.is_empty() {
            return false;
        }
        if self == Self::Admin {
            return true;
        }
        if required == "*" || required.ends_with(":*") {
            return false;
        }
        let Some((category, action)) = required.split_once(':') else {
            return false;
        };
        if category.is_empty() || action.is_empty() || action.contains(':') {
            return false;
        }
        if ADMIN_ONLY_CATEGORIES.contains(&category) {
            return false;
        }
        match self {
            Self::Admin => true,
            Self::Operator => true,
            Self::Viewer => action == "read" && !OPERATOR_CATEGORIES.contains(&category),
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Role {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or("unknown role")
    }
}

/// Coarse-grained Hub permission level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Read,
    Operate,
    Admin,
}

/// Credential mechanism used to authenticate a [`Principal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    Session,
    ApiKey,
}

/// Safe public view of a user record (password hash is never exposed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRecord {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub disabled: bool,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// Persisted session metadata matching the `sessions` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub token_hash: String,
    pub user_id: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub revoked: bool,
}

/// Persisted API key metadata matching the `api_keys` table (never holds the raw key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyRecord {
    pub id: String,
    pub user_id: String,
    pub name: String,
    /// Highest role this key may act with. The owner's role caps it further.
    pub role: Role,
    pub key_prefix: String,
    pub key_hash: String,
    pub scopes: Vec<String>,
    pub created_unix: i64,
    pub last_used_unix: Option<i64>,
    pub expires_unix: Option<i64>,
    pub revoked: bool,
}

/// Authenticated caller identity with effective role and granted scopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    pub user_id: String,
    pub username: String,
    pub role: Role,
    pub scopes: Vec<String>,
    pub auth_method: AuthMethod,
    /// Identifier of the API key used, when the caller signed in with one.
    #[serde(default)]
    pub key_id: Option<String>,
}

impl Principal {
    pub fn can_read(&self) -> bool {
        match self.auth_method {
            AuthMethod::Session => self.role.can_read(),
            AuthMethod::ApiKey => self.role.can_read() && !self.scopes.is_empty(),
        }
    }

    pub fn can_operate(&self) -> bool {
        match self.auth_method {
            AuthMethod::Session => self.role.can_operate(),
            AuthMethod::ApiKey => {
                self.role.can_operate() && self.scopes.iter().any(|s| scope_is_write_capable(s))
            }
        }
    }

    pub fn can_admin(&self) -> bool {
        match self.auth_method {
            AuthMethod::Session => self.role.can_admin(),
            AuthMethod::ApiKey => self.role.can_admin() && self.scopes.iter().any(|s| s == "*"),
        }
    }

    pub fn allows(&self, permission: Permission) -> bool {
        match permission {
            Permission::Read => self.can_read(),
            Permission::Operate => self.can_operate(),
            Permission::Admin => self.can_admin(),
        }
    }

    /// Checks the intersection of the user's role and the credential's granted scopes.
    pub fn has_scope(&self, required_scope: &str) -> bool {
        if !self.role.has_scope(required_scope) {
            return false;
        }
        match self.auth_method {
            AuthMethod::Session => true,
            AuthMethod::ApiKey => scope_allows(&self.scopes, required_scope),
        }
    }
}

/// Returns whether `granted` scopes permit `required` (exact, `category:*`, bare `category`, or `*`).
pub fn scope_allows(granted: &[String], required: &str) -> bool {
    let required = required.trim();
    if required.is_empty() {
        return false;
    }
    for entry in granted {
        let g = entry.trim();
        if g.is_empty() {
            continue;
        }
        if g == "*" || g == required {
            return true;
        }
        if let Some(category) = g.strip_suffix(":*") {
            if !category.is_empty()
                && required
                    .strip_prefix(category)
                    .is_some_and(|rest| rest.starts_with(':'))
            {
                return true;
            }
            continue;
        }
        if !g.contains(':')
            && required
                .strip_prefix(g)
                .is_some_and(|rest| rest.starts_with(':'))
        {
            return true;
        }
    }
    false
}

/// Validates and deduplicates API key scopes against known Hub scope categories.
pub fn validate_scopes(scopes: &[String]) -> Result<Vec<String>, AuthError> {
    if scopes.is_empty() {
        return Err(AuthError::InvalidScopes(
            "at least one scope is required".to_owned(),
        ));
    }
    let mut normalized = Vec::with_capacity(scopes.len());
    for raw in scopes {
        let scope = raw.trim();
        if scope.is_empty() {
            return Err(AuthError::InvalidScopes("empty scope entry".to_owned()));
        }
        if scope != "*" {
            match scope.split_once(':') {
                None => {
                    if !KNOWN_SCOPE_CATEGORIES.contains(&scope) {
                        return Err(AuthError::InvalidScopes(format!("unknown scope {scope:?}")));
                    }
                }
                Some((category, action)) => {
                    if !KNOWN_SCOPE_CATEGORIES.contains(&category) {
                        return Err(AuthError::InvalidScopes(format!(
                            "unknown scope category {category:?}"
                        )));
                    }
                    let valid_action = action == "*"
                        || (!action.is_empty()
                            && action
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
                    if !valid_action {
                        return Err(AuthError::InvalidScopes(format!(
                            "invalid scope action in {scope:?}"
                        )));
                    }
                }
            }
        }
        if !normalized.iter().any(|existing| existing == scope) {
            normalized.push(scope.to_owned());
        }
    }
    Ok(normalized)
}

fn scope_is_write_capable(scope: &str) -> bool {
    let s = scope.trim();
    if s.is_empty() {
        return false;
    }
    if s == "*" {
        return true;
    }
    match s.split_once(':') {
        None => true,
        Some((category, action)) => !category.is_empty() && action != "read",
    }
}
