//! Row models for `users`, `sessions`, and `api_keys` (`0002_auth_users_apikeys.sql`).

use std::fmt;

use serde::{Deserialize, Serialize};
use sqlx::types::Json;

/// Row model matching the `users` table in `0002_auth_users_apikeys.sql`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgUserRow {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub disabled: bool,
    pub created_unix: i64,
    pub updated_unix: i64,
}

impl fmt::Debug for PgUserRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgUserRow")
            .field("id", &self.id)
            .field("username", &self.username)
            .field("display_name", &self.display_name)
            .field("role", &self.role)
            .field("password_hash", &"[redacted]")
            .field("disabled", &self.disabled)
            .field("created_unix", &self.created_unix)
            .field("updated_unix", &self.updated_unix)
            .finish()
    }
}

/// Row model matching the `sessions` table in `0002_auth_users_apikeys.sql`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgSessionRow {
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub user_id: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub revoked: bool,
}

impl fmt::Debug for PgSessionRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgSessionRow")
            .field("token_hash", &"[redacted]")
            .field("user_id", &self.user_id)
            .field("created_unix", &self.created_unix)
            .field("expires_unix", &self.expires_unix)
            .field("revoked", &self.revoked)
            .finish()
    }
}

/// Row model matching the `api_keys` table in `0002_auth_users_apikeys.sql`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgApiKeyRow {
    pub id: String,
    pub user_id: String,
    pub name: String,
    /// `None` for a row written before API keys worked. Such a key is never accepted.
    #[serde(default)]
    pub role: Option<String>,
    pub key_prefix: String,
    #[serde(skip_serializing)]
    pub key_hash: String,
    pub scopes: Vec<String>,
    pub created_unix: i64,
    pub last_used_unix: Option<i64>,
    pub expires_unix: Option<i64>,
    pub revoked: bool,
}

impl fmt::Debug for PgApiKeyRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgApiKeyRow")
            .field("id", &self.id)
            .field("user_id", &self.user_id)
            .field("name", &self.name)
            .field("role", &self.role)
            .field("key_prefix", &self.key_prefix)
            .field("key_hash", &"[redacted]")
            .field("scopes", &self.scopes)
            .field("created_unix", &self.created_unix)
            .field("last_used_unix", &self.last_used_unix)
            .field("expires_unix", &self.expires_unix)
            .field("revoked", &self.revoked)
            .finish()
    }
}

#[derive(sqlx::FromRow)]
pub(crate) struct ApiKeyDbRow {
    id: String,
    user_id: String,
    name: String,
    role: Option<String>,
    key_prefix: String,
    key_hash: String,
    scopes: Json<Vec<String>>,
    created_unix: i64,
    last_used_unix: Option<i64>,
    expires_unix: Option<i64>,
    revoked: bool,
}

impl From<ApiKeyDbRow> for PgApiKeyRow {
    fn from(row: ApiKeyDbRow) -> Self {
        Self {
            id: row.id,
            user_id: row.user_id,
            name: row.name,
            role: row.role,
            key_prefix: row.key_prefix,
            key_hash: row.key_hash,
            scopes: row.scopes.0,
            created_unix: row.created_unix,
            last_used_unix: row.last_used_unix,
            expires_unix: row.expires_unix,
            revoked: row.revoked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PgApiKeyRow, PgSessionRow, PgUserRow};

    /// Risk: credential hashes written to logs or serialized JSON leak reusable verifier material.
    #[test]
    fn auth_rows_redact_hashes_in_debug_and_omit_them_from_json() {
        let pw_hash = "test-password-digest-secret";
        let token_hash = "test-session-digest-secret";
        let key_hash = "test-api-key-digest-secret";

        let user = PgUserRow {
            id: "usr-01".to_owned(),
            username: "ops01".to_owned(),
            display_name: "Ops".to_owned(),
            role: "operator".to_owned(),
            password_hash: pw_hash.to_owned(),
            disabled: false,
            created_unix: 1_700_000_000,
            updated_unix: 1_700_000_000,
        };
        let session = PgSessionRow {
            token_hash: token_hash.to_owned(),
            user_id: "usr-01".to_owned(),
            created_unix: 1_700_000_000,
            expires_unix: 1_700_003_600,
            revoked: false,
        };
        let api_key = PgApiKeyRow {
            id: "key-01".to_owned(),
            user_id: "usr-01".to_owned(),
            name: "ci-reader".to_owned(),
            role: Some("viewer".to_owned()),
            key_prefix: "demo1".to_owned(),
            key_hash: key_hash.to_owned(),
            scopes: vec!["assets:read".to_owned()],
            created_unix: 1_700_000_000,
            last_used_unix: None,
            expires_unix: None,
            revoked: false,
        };

        let user_debug = format!("{user:?}");
        let session_debug = format!("{session:?}");
        let key_debug = format!("{api_key:?}");
        assert!(!user_debug.contains(pw_hash));
        assert!(user_debug.contains("[redacted]"));
        assert!(!session_debug.contains(token_hash));
        assert!(session_debug.contains("[redacted]"));
        assert!(!key_debug.contains(key_hash));
        assert!(key_debug.contains("[redacted]"));

        let user_json = serde_json::to_string(&user).expect("serialize user");
        let session_json = serde_json::to_string(&session).expect("serialize session");
        let key_json = serde_json::to_string(&api_key).expect("serialize api key");
        assert!(!user_json.contains(pw_hash));
        assert!(!user_json.contains("password_hash"));
        assert!(!session_json.contains(token_hash));
        assert!(!session_json.contains("token_hash"));
        assert!(!key_json.contains(key_hash));
        assert!(!key_json.contains("key_hash"));
    }
}
