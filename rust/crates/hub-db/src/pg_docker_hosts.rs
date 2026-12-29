//! Docker hosts and the encrypted client keys that belong to them.

use crate::pg_secrets::{PgSecretsError, PgSecretsRepo};

/// Scope of the client keys in `encrypted_secrets`.
pub const DOCKER_HOST_SCOPE: &str = "docker-host";

/// Row from `docker_hosts`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgDockerHostRow {
    pub id: String,
    pub name: String,
    pub address: String,
    pub ca_cert_pem: Option<String>,
    pub client_cert_pem: Option<String>,
    pub created_by: String,
    pub created_unix: i64,
}

impl PgSecretsRepo {
    /// Saves a host together with its sealed client key, or neither.
    pub async fn insert_docker_host(
        &self,
        row: &PgDockerHostRow,
        sealed_key: Option<&[u8]>,
    ) -> Result<(), PgSecretsError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query(
                "INSERT INTO docker_hosts \
                 (id, name, address, ca_cert_pem, client_cert_pem, created_by, created_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(row.id.as_str())
            .bind(row.name.as_str())
            .bind(row.address.as_str())
            .bind(row.ca_cert_pem.as_deref())
            .bind(row.client_cert_pem.as_deref())
            .bind(row.created_by.as_str())
            .bind(row.created_unix)
            .execute(&mut *tx)
            .await?;
            if let Some(sealed) = sealed_key {
                sqlx::query(
                    "INSERT INTO encrypted_secrets \
                     (scope, name, version, ciphertext, created_unix, updated_unix) \
                     VALUES ($1, $2, 1, $3, $4, $4)",
                )
                .bind(DOCKER_HOST_SCOPE)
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

    /// Deletes a host and its client key.
    pub async fn delete_docker_host(&self, id: &str) -> Result<(), PgSecretsError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query("DELETE FROM encrypted_secrets WHERE scope = $1 AND name = $2")
                .bind(DOCKER_HOST_SCOPE)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM docker_hosts WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Lists every host, ordered by id.
    pub async fn list_docker_hosts(&self) -> Result<Vec<PgDockerHostRow>, PgSecretsError> {
        let rows = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_as::<_, PgDockerHostRow>(
                "SELECT id, name, address, ca_cert_pem, client_cert_pem, created_by, created_unix \
                 FROM docker_hosts ORDER BY id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }
}
