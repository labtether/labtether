//! Connections to Proxmox VE, Portainer, TrueNAS and Proxmox Backup Server, and the encrypted
//! secrets that belong to them.

use sqlx::{Postgres, Transaction};

use crate::pg_secrets::{PgSecretsError, PgSecretsRepo};

/// Scope of the secrets in `encrypted_secrets`.
pub const CONNECTION_SCOPE: &str = "connection";

/// Row from `connections`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgConnectionRow {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub address: String,
    pub token_id: String,
    pub ca_cert_pem: Option<String>,
    pub fingerprint: Option<String>,
    pub created_by: String,
    pub created_unix: i64,
}

impl PgSecretsRepo {
    /// Saves a new connection together with its sealed secret, or neither.
    pub async fn insert_connection(
        &self,
        row: &PgConnectionRow,
        sealed: &[u8],
    ) -> Result<(), PgSecretsError> {
        let mut tx = self.pool().begin().await?;
        sqlx::query::<Postgres>(
            "INSERT INTO connections \
             (id, kind, name, address, token_id, ca_cert_pem, fingerprint, created_by, created_unix) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(row.id.as_str())
        .bind(row.kind.as_str())
        .bind(row.name.as_str())
        .bind(row.address.as_str())
        .bind(row.token_id.as_str())
        .bind(row.ca_cert_pem.as_deref())
        .bind(row.fingerprint.as_deref())
        .bind(row.created_by.as_str())
        .bind(row.created_unix)
        .execute(&mut *tx)
        .await?;
        keep_secret(&mut tx, &row.id, sealed, row.created_unix).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Saves a change. Without `sealed` the secret stays as it is.
    pub async fn update_connection(
        &self,
        row: &PgConnectionRow,
        sealed: Option<&[u8]>,
        now_unix: i64,
    ) -> Result<(), PgSecretsError> {
        let mut tx = self.pool().begin().await?;
        let changed = sqlx::query::<Postgres>(
            "UPDATE connections SET name = $2, address = $3, token_id = $4, \
             ca_cert_pem = $5, fingerprint = $6 WHERE id = $1",
        )
        .bind(row.id.as_str())
        .bind(row.name.as_str())
        .bind(row.address.as_str())
        .bind(row.token_id.as_str())
        .bind(row.ca_cert_pem.as_deref())
        .bind(row.fingerprint.as_deref())
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 0 {
            return Err(PgSecretsError::NotFound(row.id.clone()));
        }
        if let Some(sealed) = sealed {
            keep_secret(&mut tx, &row.id, sealed, now_unix).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes a connection and its secret.
    pub async fn delete_connection(&self, id: &str) -> Result<(), PgSecretsError> {
        let mut tx = self.pool().begin().await?;
        sqlx::query::<Postgres>("DELETE FROM encrypted_secrets WHERE scope = $1 AND name = $2")
            .bind(CONNECTION_SCOPE)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query::<Postgres>("DELETE FROM connections WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Lists every connection, ordered by id.
    pub async fn list_connections(&self) -> Result<Vec<PgConnectionRow>, PgSecretsError> {
        let rows = sqlx::query_as::<Postgres, PgConnectionRow>(
            "SELECT id, kind, name, address, token_id, ca_cert_pem, fingerprint, created_by, \
             created_unix FROM connections ORDER BY id ASC",
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows)
    }
}

/// The version stays 1, because it is part of what the secret is sealed for.
async fn keep_secret(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    sealed: &[u8],
    now_unix: i64,
) -> Result<(), PgSecretsError> {
    sqlx::query::<Postgres>(
        "INSERT INTO encrypted_secrets \
         (scope, name, version, ciphertext, created_unix, updated_unix) \
         VALUES ($1, $2, 1, $3, $4, $4) \
         ON CONFLICT (scope, name) DO UPDATE \
         SET ciphertext = EXCLUDED.ciphertext, updated_unix = EXCLUDED.updated_unix",
    )
    .bind(CONNECTION_SCOPE)
    .bind(id)
    .bind(sealed)
    .bind(now_unix)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
