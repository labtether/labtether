//! PostgreSQL repository for encrypted secrets, enrollment tokens, and agent certificates.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres};
use thiserror::Error;

/// Errors returned by [`PgSecretsRepo`].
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
struct SecretVersionRow {
    scope: String,
    name: String,
    version: i64,
}

/// PostgreSQL repository wrapping [`PgPool`] for migration `0003_secrets_certs.sql`.
#[derive(Clone)]
pub struct PgSecretsRepo {
    pool: PgPool,
}

impl fmt::Debug for PgSecretsRepo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgSecretsRepo")
            .field("pool_size", &self.pool.size())
            .finish()
    }
}

impl PgSecretsRepo {
    /// Creates a repository backed by an existing migrated [`PgPool`].
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Returns a reference to the underlying [`PgPool`].
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Inserts or replaces an encrypted secret while preserving `created_unix` on updates.
    pub async fn upsert_secret(
        &self,
        scope: &str,
        name: &str,
        version: i64,
        ciphertext: &[u8],
        now_unix: i64,
    ) -> Result<PgSecretMeta, PgSecretsError> {
        validate_secret_fields(scope, name, version, ciphertext)?;
        let row = sqlx::query_as::<Postgres, PgSecretMeta>(
            "INSERT INTO encrypted_secrets (scope, name, version, ciphertext, created_unix, updated_unix) \
             VALUES ($1, $2, $3, $4, $5, $5) \
             ON CONFLICT (scope, name) DO UPDATE SET \
             version = EXCLUDED.version, ciphertext = EXCLUDED.ciphertext, updated_unix = EXCLUDED.updated_unix \
             RETURNING scope, name, version, created_unix, updated_unix",
        )
        .bind(scope)
        .bind(name)
        .bind(version)
        .bind(ciphertext)
        .bind(now_unix)
        .fetch_one(&self.pool)
        .await?;
        Ok(row)
    }

    /// Fetches a single secret including its ciphertext, if present.
    pub async fn get_secret(
        &self,
        scope: &str,
        name: &str,
    ) -> Result<Option<PgSecretRow>, PgSecretsError> {
        validate_non_empty(scope, "scope must not be empty")?;
        validate_non_empty(name, "name must not be empty")?;
        let row = sqlx::query_as::<Postgres, PgSecretRow>(
            "SELECT scope, name, version, ciphertext, created_unix, updated_unix \
             FROM encrypted_secrets WHERE scope = $1 AND name = $2",
        )
        .bind(scope)
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Lists metadata for all stored secrets ordered by `(scope, name)` without loading ciphertext.
    pub async fn list_secret_metadata(&self) -> Result<Vec<PgSecretMeta>, PgSecretsError> {
        let rows = sqlx::query_as::<Postgres, PgSecretMeta>(
            "SELECT scope, name, version, created_unix, updated_unix \
             FROM encrypted_secrets ORDER BY scope ASC, name ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Deletes a secret by `(scope, name)`, returning `true` when a row was removed.
    pub async fn delete_secret(&self, scope: &str, name: &str) -> Result<bool, PgSecretsError> {
        validate_non_empty(scope, "scope must not be empty")?;
        validate_non_empty(name, "name must not be empty")?;
        let result =
            sqlx::query::<Postgres>("DELETE FROM encrypted_secrets WHERE scope = $1 AND name = $2")
                .bind(scope)
                .bind(name)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Atomically replaces every stored secret's ciphertext for master-key rotation.
    ///
    /// Each `(scope, name, version, ciphertext)` tuple must match an existing row's
    /// current `version` and cover the full set of rows in `encrypted_secrets`;
    /// logical `version` and `created_unix` stay unchanged.
    pub async fn replace_all_ciphertexts(
        &self,
        updates: &[(String, String, i64, Vec<u8>)],
        now_unix: i64,
    ) -> Result<usize, PgSecretsError> {
        let mut seen = BTreeSet::new();
        for (scope, name, version, ciphertext) in updates {
            validate_secret_fields(scope, name, *version, ciphertext)?;
            if !seen.insert((scope.as_str(), name.as_str())) {
                return Err(PgSecretsError::InvalidInput(
                    "duplicate secret key in rotation batch",
                ));
            }
        }

        let mut tx = self.pool.begin().await?;
        let existing_rows = sqlx::query_as::<Postgres, SecretVersionRow>(
            "SELECT scope, name, version FROM encrypted_secrets ORDER BY scope ASC, name ASC FOR UPDATE",
        )
        .fetch_all(&mut *tx)
        .await?;

        let existing: BTreeMap<(&str, &str), i64> = existing_rows
            .iter()
            .map(|row| ((row.scope.as_str(), row.name.as_str()), row.version))
            .collect();

        for (scope, name, version, _) in updates {
            let Some(&current_version) = existing.get(&(scope.as_str(), name.as_str())) else {
                return Err(PgSecretsError::NotFound(format!("{scope}/{name}")));
            };
            if current_version != *version {
                return Err(PgSecretsError::SecretVersionConflict {
                    scope: scope.clone(),
                    name: name.clone(),
                });
            }
        }
        if existing.len() != updates.len() {
            return Err(PgSecretsError::RotationSetMismatch {
                expected: existing.len(),
                provided: updates.len(),
            });
        }

        if !updates.is_empty() {
            let scopes: Vec<&str> = updates.iter().map(|(s, _, _, _)| s.as_str()).collect();
            let names: Vec<&str> = updates.iter().map(|(_, n, _, _)| n.as_str()).collect();
            let versions: Vec<i64> = updates.iter().map(|(_, _, v, _)| *v).collect();
            let ciphertexts: Vec<&[u8]> = updates.iter().map(|(_, _, _, c)| c.as_slice()).collect();

            let result = sqlx::query::<Postgres>(
                "UPDATE encrypted_secrets AS s \
                 SET ciphertext = u.ciphertext, updated_unix = $5 \
                 FROM UNNEST($1::text[], $2::text[], $3::bigint[], $4::bytea[]) \
                     AS u(scope, name, version, ciphertext) \
                 WHERE s.scope = u.scope AND s.name = u.name AND s.version = u.version",
            )
            .bind(&scopes)
            .bind(&names)
            .bind(&versions)
            .bind(&ciphertexts)
            .bind(now_unix)
            .execute(&mut *tx)
            .await?;

            if result.rows_affected() as usize != updates.len() {
                let (scope, name, _, _) = &updates[0];
                return Err(PgSecretsError::SecretVersionConflict {
                    scope: scope.clone(),
                    name: name.clone(),
                });
            }
        }

        tx.commit().await?;
        Ok(updates.len())
    }

    /// Inserts an enrollment token row after validating table constraints.
    pub async fn insert_enrollment_token(
        &self,
        token: &PgEnrollmentTokenRow,
    ) -> Result<(), PgSecretsError> {
        validate_non_empty(&token.id, "token id must not be empty")?;
        validate_non_empty(&token.token_hash, "token_hash must not be empty")?;
        if token.expires_unix < token.created_unix {
            return Err(PgSecretsError::InvalidInput(
                "expires_unix must be >= created_unix",
            ));
        }
        if token.used_unix.is_some() != token.used_by_asset_id.is_some() {
            return Err(PgSecretsError::InvalidInput(
                "used_unix and used_by_asset_id must both be set or both be null",
            ));
        }
        if let Some(asset_id) = &token.used_by_asset_id {
            validate_non_empty(asset_id, "used_by_asset_id must not be empty when set")?;
        }

        sqlx::query::<Postgres>(
            "INSERT INTO enrollment_tokens (id, token_hash, label, created_by, created_unix, expires_unix, used_unix, used_by_asset_id, revoked, asset_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(token.id.as_str())
        .bind(token.token_hash.as_str())
        .bind(token.label.as_str())
        .bind(token.created_by.as_str())
        .bind(token.created_unix)
        .bind(token.expires_unix)
        .bind(token.used_unix)
        .bind(token.used_by_asset_id.as_deref())
        .bind(token.revoked)
        .bind(token.asset_id.as_deref())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Atomically redeems a single-use enrollment token and upserts the agent certificate.
    #[allow(clippy::too_many_arguments)]
    pub async fn redeem_enrollment_token_and_upsert_cert(
        &self,
        token_hash: &str,
        asset_id: &str,
        fingerprint_sha256: &str,
        subject: &str,
        not_before_unix: i64,
        not_after_unix: i64,
        now_unix: i64,
    ) -> Result<PgAgentCertRow, PgSecretsError> {
        validate_non_empty(token_hash, "token_hash must not be empty")?;
        validate_non_empty(asset_id, "asset_id must not be empty")?;
        validate_non_empty(fingerprint_sha256, "fingerprint_sha256 must not be empty")?;
        if not_after_unix < not_before_unix {
            return Err(PgSecretsError::InvalidInput(
                "not_after_unix must be >= not_before_unix",
            ));
        }

        let mut tx = self.pool.begin().await?;
        let token = sqlx::query_as::<Postgres, PgEnrollmentTokenRow>(
            "SELECT id, token_hash, label, created_by, created_unix, expires_unix, used_unix, used_by_asset_id, revoked, asset_id \
             FROM enrollment_tokens WHERE token_hash = $1 FOR UPDATE",
        )
        .bind(token_hash)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(token) = token else {
            return Err(PgSecretsError::NotFound("enrollment token".to_owned()));
        };
        if token.revoked {
            return Err(PgSecretsError::TokenRevoked);
        }
        if token.used_unix.is_some() {
            return Err(PgSecretsError::TokenAlreadyUsed);
        }
        if now_unix >= token.expires_unix {
            return Err(PgSecretsError::TokenExpired);
        }

        let marked = sqlx::query::<Postgres>(
            "UPDATE enrollment_tokens SET used_unix = $2, used_by_asset_id = $3 \
             WHERE id = $1 AND used_unix IS NULL AND NOT revoked AND expires_unix > $2",
        )
        .bind(token.id.as_str())
        .bind(now_unix)
        .bind(asset_id)
        .execute(&mut *tx)
        .await?;
        if marked.rows_affected() != 1 {
            return Err(PgSecretsError::TokenAlreadyUsed);
        }

        let cert = sqlx::query_as::<Postgres, PgAgentCertRow>(
            "INSERT INTO agent_certificates (asset_id, fingerprint_sha256, subject, not_before_unix, not_after_unix, revoked, revoked_unix) \
             VALUES ($1, $2, $3, $4, $5, FALSE, NULL) \
             ON CONFLICT (asset_id) DO UPDATE SET \
             fingerprint_sha256 = EXCLUDED.fingerprint_sha256, subject = EXCLUDED.subject, \
             not_before_unix = EXCLUDED.not_before_unix, not_after_unix = EXCLUDED.not_after_unix, \
             revoked = FALSE, revoked_unix = NULL \
             RETURNING asset_id, fingerprint_sha256, subject, not_before_unix, not_after_unix, revoked, revoked_unix",
        )
        .bind(asset_id)
        .bind(fingerprint_sha256)
        .bind(subject)
        .bind(not_before_unix)
        .bind(not_after_unix)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| {
            if is_unique_violation(&err) {
                PgSecretsError::DuplicateFingerprint
            } else {
                PgSecretsError::Database(err)
            }
        })?;

        tx.commit().await?;
        Ok(cert)
    }

    /// Gives an unused enrollment token to the first device that connects with it.
    ///
    /// Returns `false` when the token is unknown, used, revoked, or expired.
    pub async fn claim_enrollment_token(
        &self,
        token_id: &str,
        asset_id: &str,
        now_unix: i64,
    ) -> Result<bool, PgSecretsError> {
        validate_non_empty(token_id, "token id must not be empty")?;
        validate_non_empty(asset_id, "asset_id must not be empty")?;
        let claimed = sqlx::query::<Postgres>(
            "UPDATE enrollment_tokens SET used_unix = $2, used_by_asset_id = $3 \
             WHERE id = $1 AND used_unix IS NULL AND NOT revoked AND expires_unix > $2",
        )
        .bind(token_id)
        .bind(now_unix)
        .bind(asset_id)
        .execute(&self.pool)
        .await?;
        Ok(claimed.rows_affected() == 1)
    }

    /// Marks an enrollment token as revoked and returns the updated row.
    pub async fn revoke_enrollment_token(
        &self,
        token_id: &str,
    ) -> Result<PgEnrollmentTokenRow, PgSecretsError> {
        validate_non_empty(token_id, "token id must not be empty")?;
        let row = sqlx::query_as::<Postgres, PgEnrollmentTokenRow>(
            "UPDATE enrollment_tokens SET revoked = TRUE WHERE id = $1 \
             RETURNING id, token_hash, label, created_by, created_unix, expires_unix, used_unix, used_by_asset_id, revoked, asset_id",
        )
        .bind(token_id)
        .fetch_optional(&self.pool)
        .await?;
        row.ok_or_else(|| PgSecretsError::NotFound(token_id.to_owned()))
    }

    /// Lists all enrollment tokens ordered by `id`.
    pub async fn list_enrollment_tokens(
        &self,
    ) -> Result<Vec<PgEnrollmentTokenRow>, PgSecretsError> {
        let rows = sqlx::query_as::<Postgres, PgEnrollmentTokenRow>(
            "SELECT id, token_hash, label, created_by, created_unix, expires_unix, used_unix, used_by_asset_id, revoked, asset_id \
             FROM enrollment_tokens ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Fetches an agent certificate by `asset_id`, if present.
    pub async fn get_agent_cert(
        &self,
        asset_id: &str,
    ) -> Result<Option<PgAgentCertRow>, PgSecretsError> {
        validate_non_empty(asset_id, "asset_id must not be empty")?;
        let row = sqlx::query_as::<Postgres, PgAgentCertRow>(
            "SELECT asset_id, fingerprint_sha256, subject, not_before_unix, not_after_unix, revoked, revoked_unix \
             FROM agent_certificates WHERE asset_id = $1",
        )
        .bind(asset_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Revokes an agent certificate, keeping the original `revoked_unix` on repeated calls.
    pub async fn revoke_agent_cert(
        &self,
        asset_id: &str,
        now_unix: i64,
    ) -> Result<PgAgentCertRow, PgSecretsError> {
        validate_non_empty(asset_id, "asset_id must not be empty")?;
        let row = sqlx::query_as::<Postgres, PgAgentCertRow>(
            "UPDATE agent_certificates SET revoked = TRUE, revoked_unix = COALESCE(revoked_unix, $2) \
             WHERE asset_id = $1 \
             RETURNING asset_id, fingerprint_sha256, subject, not_before_unix, not_after_unix, revoked, revoked_unix",
        )
        .bind(asset_id)
        .bind(now_unix)
        .fetch_optional(&self.pool)
        .await?;
        row.ok_or_else(|| PgSecretsError::NotFound(asset_id.to_owned()))
    }

    /// Lists all agent certificates ordered by `asset_id`.
    pub async fn list_agent_certs(&self) -> Result<Vec<PgAgentCertRow>, PgSecretsError> {
        let rows = sqlx::query_as::<Postgres, PgAgentCertRow>(
            "SELECT asset_id, fingerprint_sha256, subject, not_before_unix, not_after_unix, revoked, revoked_unix \
             FROM agent_certificates ORDER BY asset_id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }
}

fn validate_non_empty(value: &str, err: &'static str) -> Result<(), PgSecretsError> {
    if value.trim().is_empty() {
        return Err(PgSecretsError::InvalidInput(err));
    }
    Ok(())
}

fn validate_secret_fields(
    scope: &str,
    name: &str,
    version: i64,
    ciphertext: &[u8],
) -> Result<(), PgSecretsError> {
    validate_non_empty(scope, "scope must not be empty")?;
    validate_non_empty(name, "name must not be empty")?;
    if version < 1 {
        return Err(PgSecretsError::InvalidInput("version must be at least 1"));
    }
    if ciphertext.is_empty() {
        return Err(PgSecretsError::InvalidInput("ciphertext must not be empty"));
    }
    Ok(())
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db_err) if db_err.code().as_deref() == Some("23505")
    )
}
