//! Saved IPMI Serial over LAN (SOL) and hardware serial console records and encrypted BMC passwords.

use crate::pg_secrets::{PgSecretsError, PgSecretsRepo};

/// Scope of console secrets in `encrypted_secrets`.
pub const CONSOLE_SCOPE: &str = "console";

const KEEP_SECRET_SQL: &str = "INSERT INTO encrypted_secrets \
     (scope, name, version, ciphertext, created_unix, updated_unix) \
     VALUES ($1, $2, 1, $3, $4, $4) \
     ON CONFLICT (scope, name) DO UPDATE \
     SET ciphertext = EXCLUDED.ciphertext, updated_unix = EXCLUDED.updated_unix";

/// Row from `consoles`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgConsoleRow {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub asset_id: Option<String>,
    pub host: String,
    pub port: i32,
    pub username: String,
    pub cipher_suite: i32,
    pub device_path: String,
    pub baud_rate: i32,
    pub created_by: String,
    pub created_unix: i64,
}

impl PgSecretsRepo {
    /// Saves a new console together with its optional sealed BMC password.
    pub async fn insert_console(
        &self,
        row: &PgConsoleRow,
        sealed: Option<&[u8]>,
    ) -> Result<(), PgSecretsError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query(
                "INSERT INTO consoles \
                 (id, kind, name, asset_id, host, port, username, cipher_suite, \
                  device_path, baud_rate, created_by, created_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            )
            .bind(row.id.as_str())
            .bind(row.kind.as_str())
            .bind(row.name.as_str())
            .bind(row.asset_id.as_deref())
            .bind(row.host.as_str())
            .bind(row.port)
            .bind(row.username.as_str())
            .bind(row.cipher_suite)
            .bind(row.device_path.as_str())
            .bind(row.baud_rate)
            .bind(row.created_by.as_str())
            .bind(row.created_unix)
            .execute(&mut *tx)
            .await?;
            if let Some(sealed) = sealed {
                sqlx::query(KEEP_SECRET_SQL)
                    .bind(CONSOLE_SCOPE)
                    .bind(row.id.as_str())
                    .bind(sealed)
                    .bind(row.created_unix)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Updates a console. Without `sealed` any existing BMC password stays unchanged.
    pub async fn update_console(
        &self,
        row: &PgConsoleRow,
        sealed: Option<&[u8]>,
        now_unix: i64,
    ) -> Result<(), PgSecretsError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            let changed = sqlx::query(
                "UPDATE consoles SET name = $2, asset_id = $3, host = $4, port = $5, \
                 username = $6, cipher_suite = $7, device_path = $8, baud_rate = $9 \
                 WHERE id = $1",
            )
            .bind(row.id.as_str())
            .bind(row.name.as_str())
            .bind(row.asset_id.as_deref())
            .bind(row.host.as_str())
            .bind(row.port)
            .bind(row.username.as_str())
            .bind(row.cipher_suite)
            .bind(row.device_path.as_str())
            .bind(row.baud_rate)
            .execute(&mut *tx)
            .await?;
            if changed.rows_affected() == 0 {
                return Err(PgSecretsError::NotFound(row.id.clone()));
            }
            if let Some(sealed) = sealed {
                sqlx::query(KEEP_SECRET_SQL)
                    .bind(CONSOLE_SCOPE)
                    .bind(row.id.as_str())
                    .bind(sealed)
                    .bind(now_unix)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Deletes a console and its encrypted secret (if any).
    pub async fn delete_console(&self, id: &str) -> Result<(), PgSecretsError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query("DELETE FROM encrypted_secrets WHERE scope = $1 AND name = $2")
                .bind(CONSOLE_SCOPE)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM consoles WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Lists every saved console, ordered by id.
    pub async fn list_consoles(&self) -> Result<Vec<PgConsoleRow>, PgSecretsError> {
        let rows = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_as::<_, PgConsoleRow>(
                "SELECT id, kind, name, asset_id, host, port, username, cipher_suite, \
                 device_path, baud_rate, created_by, created_unix \
                 FROM consoles ORDER BY id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }
}
