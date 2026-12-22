//! Credentials that devices got in exchange for their enrollment token.

use std::fmt;

use sqlx::Postgres;

use crate::pg_secrets::{PgSecretsError, PgSecretsRepo};

/// Row from `agent_credentials`. Redacts the hash in `Debug`.
#[derive(Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgDeviceCredentialRow {
    pub id: String,
    pub credential_hash: String,
    pub asset_id: String,
    pub token_id: String,
    pub created_unix: i64,
    pub first_used_unix: Option<i64>,
    pub revoked: bool,
    pub revoked_unix: Option<i64>,
}

impl fmt::Debug for PgDeviceCredentialRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgDeviceCredentialRow")
            .field("id", &self.id)
            .field("credential_hash", &"[REDACTED]")
            .field("asset_id", &self.asset_id)
            .field("revoked", &self.revoked)
            .finish_non_exhaustive()
    }
}

impl PgSecretsRepo {
    /// Stores a new credential in place of an unused one from the same token.
    ///
    /// Returns `false` when the token was revoked or already swapped.
    pub async fn insert_device_credential(
        &self,
        row: &PgDeviceCredentialRow,
    ) -> Result<bool, PgSecretsError> {
        let mut tx = self.pool().begin().await?;
        sqlx::query::<Postgres>(
            "DELETE FROM agent_credentials \
             WHERE token_id = $1 AND first_used_unix IS NULL AND NOT revoked",
        )
        .bind(row.token_id.as_str())
        .execute(&mut *tx)
        .await?;
        let added = sqlx::query::<Postgres>(
            "INSERT INTO agent_credentials (id, credential_hash, asset_id, token_id, created_unix) \
             SELECT $1, $2, $3, $4, $5 \
             WHERE EXISTS (SELECT 1 FROM enrollment_tokens WHERE id = $4 AND NOT revoked) \
             AND NOT EXISTS (SELECT 1 FROM agent_credentials WHERE token_id = $4)",
        )
        .bind(row.id.as_str())
        .bind(row.credential_hash.as_str())
        .bind(row.asset_id.as_str())
        .bind(row.token_id.as_str())
        .bind(row.created_unix)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(added.rows_affected() == 1)
    }

    /// Notes the first use of a credential and revokes every other one of the device.
    ///
    /// Returns `false` when the credential is unknown or revoked.
    pub async fn confirm_device_credential(
        &self,
        id: &str,
        now_unix: i64,
    ) -> Result<bool, PgSecretsError> {
        let mut tx = self.pool().begin().await?;
        let asset_id: Option<String> = sqlx::query_scalar::<Postgres, String>(
            "UPDATE agent_credentials SET first_used_unix = COALESCE(first_used_unix, $2) \
             WHERE id = $1 AND NOT revoked RETURNING asset_id",
        )
        .bind(id)
        .bind(now_unix)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(asset_id) = asset_id else {
            return Ok(false);
        };
        sqlx::query::<Postgres>(
            "UPDATE agent_credentials SET revoked = TRUE, revoked_unix = $3 \
             WHERE asset_id = $1 AND id <> $2 AND NOT revoked",
        )
        .bind(asset_id.as_str())
        .bind(id)
        .bind(now_unix)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Revokes every credential of a device.
    pub async fn revoke_device_credentials(
        &self,
        asset_id: &str,
        now_unix: i64,
    ) -> Result<(), PgSecretsError> {
        sqlx::query::<Postgres>(
            "UPDATE agent_credentials SET revoked = TRUE, revoked_unix = $2 \
             WHERE asset_id = $1 AND NOT revoked",
        )
        .bind(asset_id)
        .bind(now_unix)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Revokes the credentials that replaced an enrollment token.
    pub async fn revoke_credentials_of_token(
        &self,
        token_id: &str,
        now_unix: i64,
    ) -> Result<(), PgSecretsError> {
        sqlx::query::<Postgres>(
            "UPDATE agent_credentials SET revoked = TRUE, revoked_unix = $2 \
             WHERE token_id = $1 AND NOT revoked",
        )
        .bind(token_id)
        .bind(now_unix)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Lists every credential record.
    pub async fn list_device_credentials(
        &self,
    ) -> Result<Vec<PgDeviceCredentialRow>, PgSecretsError> {
        let rows = sqlx::query_as::<Postgres, PgDeviceCredentialRow>(
            "SELECT id, credential_hash, asset_id, token_id, created_unix, first_used_unix, \
             revoked, revoked_unix FROM agent_credentials ORDER BY id ASC",
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows)
    }
}
