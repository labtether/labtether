//! Row and error types for encrypted secrets, enrollment tokens, and agent certificates.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by [`crate::pg_secrets::PgSecretsRepo`].
#[derive(Debug, Error)]
pub enum PgSecretsError {
    #[error("invalid input: {0}")]
    InvalidInput(&'static str),
    #[error("record not found: {0}")]
    NotFound(String),
    #[error("enrollment token revoked")]
    TokenRevoked,
    #[error("enrollment token already used")]
    TokenAlreadyUsed,
    #[error("enrollment token expired")]
    TokenExpired,
    #[error("certificate fingerprint already assigned to another asset")]
    DuplicateFingerprint,
    #[error("secret version conflict for {scope}/{name}")]
    SecretVersionConflict { scope: String, name: String },
    #[error("rotation batch must match all stored secrets: expected {expected}, got {provided}")]
    RotationSetMismatch { expected: usize, provided: usize },
    #[error("database query failed: {0}")]
    Database(#[from] sqlx::Error),
}

/// Full row from `encrypted_secrets`. Redacts `ciphertext` in `Debug` and skips it on serialize.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgSecretRow {
    pub scope: String,
    pub name: String,
    pub version: i64,
    #[serde(skip_serializing)]
    pub ciphertext: Vec<u8>,
    pub created_unix: i64,
    pub updated_unix: i64,
}

impl fmt::Debug for PgSecretRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgSecretRow")
            .field("scope", &self.scope)
            .field("name", &self.name)
            .field("version", &self.version)
            .field("ciphertext", &"[REDACTED]")
            .field("created_unix", &self.created_unix)
            .field("updated_unix", &self.updated_unix)
            .finish()
    }
}

/// Non-secret metadata projection from `encrypted_secrets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgSecretMeta {
    pub scope: String,
    pub name: String,
    pub version: i64,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// Row from `enrollment_tokens`. Redacts `token_hash` in `Debug` and skips it on serialize.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgEnrollmentTokenRow {
    pub id: String,
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub label: String,
    pub created_by: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub used_unix: Option<i64>,
    pub used_by_asset_id: Option<String>,
    pub revoked: bool,
    /// The only device that may use this token.
    pub asset_id: Option<String>,
}

impl fmt::Debug for PgEnrollmentTokenRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgEnrollmentTokenRow")
            .field("id", &self.id)
            .field("token_hash", &"[REDACTED]")
            .field("label", &self.label)
            .field("created_by", &self.created_by)
            .field("created_unix", &self.created_unix)
            .field("expires_unix", &self.expires_unix)
            .field("used_unix", &self.used_unix)
            .field("used_by_asset_id", &self.used_by_asset_id)
            .field("revoked", &self.revoked)
            .finish()
    }
}

/// Row from `agent_certificates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgAgentCertRow {
    pub asset_id: String,
    pub fingerprint_sha256: String,
    pub subject: String,
    pub not_before_unix: i64,
    pub not_after_unix: i64,
    pub revoked: bool,
    pub revoked_unix: Option<i64>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct SecretVersionRow {
    pub(crate) scope: String,
    pub(crate) name: String,
    pub(crate) version: i64,
}
