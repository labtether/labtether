//! Two-factor sign-in, single sign-on and ended sessions (`0030_sign_in.sql`).

use serde::{Deserialize, Serialize};
pub use sqlx::types::Json;
use sqlx::{Postgres, Sqlite};

use crate::db_pool::DbPool;
use crate::pg_auth::{PgAuthRepo, PgUserRow};
use crate::store::StoreError;

/// Scope of the authenticator keys in `encrypted_secrets`, under the id of the user.
pub const TWO_FACTOR_SCOPE: &str = "two-factor";
/// Scope and name of the provider's client secret in `encrypted_secrets`.
pub const SSO_SCOPE: &str = "sso";
pub const SSO_SECRET: &str = "client-secret";

const UPSERT_SECRET_SQL: &str = "INSERT INTO encrypted_secrets \
     (scope, name, version, ciphertext, created_unix, updated_unix) \
     VALUES ($1, $2, 1, $3, $4, $4) \
     ON CONFLICT (scope, name) DO UPDATE SET version = 1, \
     ciphertext = EXCLUDED.ciphertext, updated_unix = EXCLUDED.updated_unix";

const DELETE_SECRET_SQL: &str = "DELETE FROM encrypted_secrets WHERE scope = $1 AND name = $2";

/// A recovery code. Only its hash is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryCode {
    pub hash: String,
    pub used_unix: Option<i64>,
}

/// Two-factor sign-in of one user, with the encrypted key of their app.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgTwoFactorRow {
    pub user_id: String,
    /// `None` when the encrypted key is missing from the database.
    pub sealed_key: Option<Vec<u8>>,
    pub enabled_unix: i64,
    pub last_step: i64,
    pub recovery_codes: Json<Vec<RecoveryCode>>,
}

/// Links a person at a provider to an account of this Hub.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgSsoIdentityRow {
    pub issuer: String,
    pub subject: String,
    pub user_id: String,
    pub created_unix: i64,
}

/// How this Hub signs people in with a provider. The client secret is not in it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgSsoSettings {
    pub enabled: bool,
    pub display_name: String,
    pub issuer: String,
    pub client_id: String,
    pub scopes: Json<Vec<String>>,
    pub role_claim: String,
    pub admin_values: Json<Vec<String>>,
    pub operator_values: Json<Vec<String>>,
    pub default_role: String,
    pub create_accounts: bool,
    pub ca_cert_pem: Option<String>,
    pub updated_unix: i64,
}

/// What happens to the stored client secret when the settings are saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretChange<'a> {
    Keep,
    Remove,
    Set(&'a [u8]),
}

impl PgAuthRepo {
    pub async fn list_two_factor(&self) -> Result<Vec<PgTwoFactorRow>, StoreError> {
        let rows = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_as::<_, PgTwoFactorRow>(
                "SELECT t.user_id, s.ciphertext AS sealed_key, t.enabled_unix, t.last_step, \
                 t.recovery_codes FROM user_two_factor t \
                 LEFT JOIN encrypted_secrets s ON s.scope = $1 AND s.name = t.user_id \
                 ORDER BY t.user_id",
            )
            .bind(TWO_FACTOR_SCOPE)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Turns two-factor sign-in on: the row and its encrypted key, or neither.
    pub async fn insert_two_factor(&self, row: &PgTwoFactorRow) -> Result<(), StoreError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query(
                "INSERT INTO user_two_factor (user_id, enabled_unix, last_step, recovery_codes) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(row.user_id.as_str())
            .bind(row.enabled_unix)
            .bind(row.last_step)
            .bind(&row.recovery_codes)
            .execute(&mut *tx)
            .await?;
            if let Some(sealed) = &row.sealed_key {
                sqlx::query(UPSERT_SECRET_SQL)
                    .bind(TWO_FACTOR_SCOPE)
                    .bind(row.user_id.as_str())
                    .bind(sealed.as_slice())
                    .bind(row.enabled_unix)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Saves which codes were used, before the sign-in is accepted.
    pub async fn save_two_factor_use(&self, row: &PgTwoFactorRow) -> Result<(), StoreError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query(
                "UPDATE user_two_factor SET last_step = $2, recovery_codes = $3 WHERE user_id = $1",
            )
            .bind(row.user_id.as_str())
            .bind(row.last_step)
            .bind(&row.recovery_codes)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        match affected {
            0 => Err(sqlx::Error::RowNotFound.into()),
            _ => Ok(()),
        }
    }

    pub async fn delete_two_factor(&self, user_id: &str) -> Result<(), StoreError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query(DELETE_SECRET_SQL)
                .bind(TWO_FACTOR_SCOPE)
                .bind(user_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM user_two_factor WHERE user_id = $1")
                .bind(user_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Ends all sessions of a user, except the one with the hash `keep`.
    pub async fn revoke_user_sessions(
        &self,
        user_id: &str,
        keep: Option<&str>,
    ) -> Result<(), StoreError> {
        match self.pool() {
            DbPool::Postgres(pool) => {
                sqlx::query::<Postgres>(
                    "UPDATE sessions SET revoked = TRUE \
                     WHERE user_id = $1 AND NOT revoked AND token_hash IS DISTINCT FROM $2",
                )
                .bind(user_id)
                .bind(keep)
                .execute(pool)
                .await?;
            }
            DbPool::Sqlite(pool) => {
                sqlx::query::<Sqlite>(
                    "UPDATE sessions SET revoked = TRUE \
                     WHERE user_id = $1 AND NOT revoked AND token_hash IS NOT $2",
                )
                .bind(user_id)
                .bind(keep)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    /// Saves another password hash and ends the sessions of the user, except the one with the
    /// hash `keep`, or does neither.
    pub async fn set_password(
        &self,
        user_id: &str,
        password_hash: &str,
        keep: Option<&str>,
        updated_unix: i64,
    ) -> Result<(), StoreError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            let changed =
                sqlx::query("UPDATE users SET password_hash = $2, updated_unix = $3 WHERE id = $1")
                    .bind(user_id)
                    .bind(password_hash)
                    .bind(updated_unix)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
            if changed == 0 {
                return Err(sqlx::Error::RowNotFound.into());
            }
            sqlx::query(
                "UPDATE sessions SET revoked = TRUE \
                 WHERE user_id = $1 AND NOT revoked AND token_hash <> COALESCE($2, '')",
            )
            .bind(user_id)
            .bind(keep)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    pub async fn set_user_role(
        &self,
        user_id: &str,
        role: &str,
        updated_unix: i64,
    ) -> Result<(), StoreError> {
        crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query("UPDATE users SET role = $2, updated_unix = $3 WHERE id = $1")
                .bind(user_id)
                .bind(role)
                .bind(updated_unix)
                .execute(pool)
                .await
                .map(|_| ())
        })?;
        Ok(())
    }

    /// Permanently deletes a user, their sealed two-factor secret, and cascaded auth rows.
    pub async fn delete_user(&self, user_id: &str) -> Result<bool, StoreError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query(DELETE_SECRET_SQL)
                .bind(TWO_FACTOR_SCOPE)
                .bind(user_id)
                .execute(&mut *tx)
                .await?;
            let deleted = sqlx::query("DELETE FROM users WHERE id = $1")
                .bind(user_id)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            tx.commit().await?;
            Ok(deleted > 0)
        })
    }

    pub async fn list_sso_identities(&self) -> Result<Vec<PgSsoIdentityRow>, StoreError> {
        let rows = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_as::<_, PgSsoIdentityRow>(
                "SELECT issuer, subject, user_id, created_unix FROM sso_identities \
                 ORDER BY issuer, subject",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Saves a new account together with the person at the provider it belongs to.
    pub async fn insert_sso_user(
        &self,
        user: &PgUserRow,
        identity: &PgSsoIdentityRow,
    ) -> Result<(), StoreError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query(
                "INSERT INTO users (id, username, display_name, role, password_hash, disabled, \
                 created_unix, updated_unix) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(user.id.as_str())
            .bind(user.username.as_str())
            .bind(user.display_name.as_str())
            .bind(user.role.as_str())
            .bind(user.password_hash.as_str())
            .bind(user.disabled)
            .bind(user.created_unix)
            .bind(user.updated_unix)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO sso_identities (issuer, subject, user_id, created_unix) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(identity.issuer.as_str())
            .bind(identity.subject.as_str())
            .bind(identity.user_id.as_str())
            .bind(identity.created_unix)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    pub async fn get_sso_settings(&self) -> Result<Option<PgSsoSettings>, StoreError> {
        let row = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_as::<_, PgSsoSettings>(
                "SELECT enabled, display_name, issuer, client_id, scopes, role_claim, admin_values, \
                 operator_values, default_role, create_accounts, ca_cert_pem, updated_unix \
                 FROM sso_settings WHERE id = 1",
            )
            .fetch_optional(pool)
            .await
        })?;
        Ok(row)
    }

    /// Returns the encrypted client secret of the provider.
    pub async fn get_sso_secret(&self) -> Result<Option<Vec<u8>>, StoreError> {
        let sealed = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT ciphertext FROM encrypted_secrets WHERE scope = $1 AND name = $2",
            )
            .bind(SSO_SCOPE)
            .bind(SSO_SECRET)
            .fetch_optional(pool)
            .await
        })?;
        Ok(sealed)
    }

    /// Saves the settings and the change to the client secret, or neither.
    pub async fn save_sso_settings(
        &self,
        settings: &PgSsoSettings,
        secret: SecretChange<'_>,
    ) -> Result<(), StoreError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query(
                "INSERT INTO sso_settings (id, enabled, display_name, issuer, client_id, scopes, \
                 role_claim, admin_values, operator_values, default_role, create_accounts, \
                 ca_cert_pem, updated_unix) \
                 VALUES (1, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
                 ON CONFLICT (id) DO UPDATE SET enabled = EXCLUDED.enabled, \
                 display_name = EXCLUDED.display_name, issuer = EXCLUDED.issuer, \
                 client_id = EXCLUDED.client_id, scopes = EXCLUDED.scopes, \
                 role_claim = EXCLUDED.role_claim, admin_values = EXCLUDED.admin_values, \
                 operator_values = EXCLUDED.operator_values, default_role = EXCLUDED.default_role, \
                 create_accounts = EXCLUDED.create_accounts, ca_cert_pem = EXCLUDED.ca_cert_pem, \
                 updated_unix = EXCLUDED.updated_unix",
            )
            .bind(settings.enabled)
            .bind(settings.display_name.as_str())
            .bind(settings.issuer.as_str())
            .bind(settings.client_id.as_str())
            .bind(&settings.scopes)
            .bind(settings.role_claim.as_str())
            .bind(&settings.admin_values)
            .bind(&settings.operator_values)
            .bind(settings.default_role.as_str())
            .bind(settings.create_accounts)
            .bind(settings.ca_cert_pem.as_deref())
            .bind(settings.updated_unix)
            .execute(&mut *tx)
            .await?;
            match secret {
                SecretChange::Keep => {}
                SecretChange::Remove => {
                    sqlx::query(DELETE_SECRET_SQL)
                        .bind(SSO_SCOPE)
                        .bind(SSO_SECRET)
                        .execute(&mut *tx)
                        .await?;
                }
                SecretChange::Set(sealed) => {
                    sqlx::query(UPSERT_SECRET_SQL)
                        .bind(SSO_SCOPE)
                        .bind(SSO_SECRET)
                        .bind(sealed)
                        .bind(settings.updated_unix)
                        .execute(&mut *tx)
                        .await?;
                }
            }
            tx.commit().await?;
            Ok(())
        })
    }
}
