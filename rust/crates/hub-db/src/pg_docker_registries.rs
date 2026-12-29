//! Private Docker registries and their AES-256-GCM sealed credentials in `encrypted_secrets`.

use crate::pg_secrets::{PgSecretsError, PgSecretsRepo};

/// Scope of Docker registry credentials in `encrypted_secrets`.
pub const DOCKER_REGISTRY_SCOPE: &str = "docker-registry";

const KEEP_SECRET_SQL: &str = "INSERT INTO encrypted_secrets \
     (scope, name, version, ciphertext, created_unix, updated_unix) \
     VALUES ($1, $2, 1, $3, $4, $4) \
     ON CONFLICT (scope, name) DO UPDATE \
     SET ciphertext = EXCLUDED.ciphertext, updated_unix = EXCLUDED.updated_unix";

/// Row from `docker_registries`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgDockerRegistryRow {
    pub id: String,
    pub name: String,
    pub server: String,
    pub username: String,
    pub created_by: String,
    pub created_unix: i64,
}

impl PgSecretsRepo {
    /// Saves a new Docker registry and its sealed password atomically.
    pub async fn insert_docker_registry(
        &self,
        row: &PgDockerRegistryRow,
        sealed: &[u8],
    ) -> Result<(), PgSecretsError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query(
                "INSERT INTO docker_registries \
                 (id, name, server, username, created_by, created_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(row.id.as_str())
            .bind(row.name.as_str())
            .bind(row.server.as_str())
            .bind(row.username.as_str())
            .bind(row.created_by.as_str())
            .bind(row.created_unix)
            .execute(&mut *tx)
            .await?;
            sqlx::query(KEEP_SECRET_SQL)
                .bind(DOCKER_REGISTRY_SCOPE)
                .bind(row.id.as_str())
                .bind(sealed)
                .bind(row.created_unix)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Updates a Docker registry. When `sealed` is `None`, the saved password stays unchanged.
    pub async fn update_docker_registry(
        &self,
        row: &PgDockerRegistryRow,
        sealed: Option<&[u8]>,
        now_unix: i64,
    ) -> Result<(), PgSecretsError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            let changed = sqlx::query(
                "UPDATE docker_registries SET name = $2, server = $3, username = $4 \
                 WHERE id = $1",
            )
            .bind(row.id.as_str())
            .bind(row.name.as_str())
            .bind(row.server.as_str())
            .bind(row.username.as_str())
            .execute(&mut *tx)
            .await?;
            if changed.rows_affected() == 0 {
                return Err(PgSecretsError::NotFound(row.id.clone()));
            }
            if let Some(sealed) = sealed {
                sqlx::query(KEEP_SECRET_SQL)
                    .bind(DOCKER_REGISTRY_SCOPE)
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

    /// Deletes a Docker registry and its sealed password atomically.
    pub async fn delete_docker_registry(&self, id: &str) -> Result<(), PgSecretsError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query("DELETE FROM encrypted_secrets WHERE scope = $1 AND name = $2")
                .bind(DOCKER_REGISTRY_SCOPE)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM docker_registries WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Lists every saved Docker registry, ordered by id.
    pub async fn list_docker_registries(&self) -> Result<Vec<PgDockerRegistryRow>, PgSecretsError> {
        let rows = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_as::<_, PgDockerRegistryRow>(
                "SELECT id, name, server, username, created_by, created_unix \
                 FROM docker_registries ORDER BY id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }
}
