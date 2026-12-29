//! In-flight Docker container image swaps persisted so a Hub restart can recover them.

use crate::pg_secrets::{PgSecretsError, PgSecretsRepo};

/// Row from `pending_container_swaps`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgPendingSwapRow {
    pub id: String,
    pub connector_id: String,
    pub host_name: String,
    pub container_name: String,
    pub old_id: String,
    pub new_id: Option<String>,
    pub aside_name: String,
    pub was_running: bool,
    pub actor: String,
    pub started_unix: i64,
}

impl PgSecretsRepo {
    /// Records an in-flight container swap before mutating containers on the Docker host.
    pub async fn insert_pending_swap(&self, row: &PgPendingSwapRow) -> Result<(), PgSecretsError> {
        crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query(
                "INSERT INTO pending_container_swaps \
                 (id, connector_id, host_name, container_name, old_id, new_id, aside_name, \
                  was_running, actor, started_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
                 ON CONFLICT (id) DO UPDATE SET new_id = EXCLUDED.new_id",
            )
            .bind(row.id.as_str())
            .bind(row.connector_id.as_str())
            .bind(row.host_name.as_str())
            .bind(row.container_name.as_str())
            .bind(row.old_id.as_str())
            .bind(row.new_id.as_deref())
            .bind(row.aside_name.as_str())
            .bind(row.was_running)
            .bind(row.actor.as_str())
            .bind(row.started_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Saves the newly created replacement container ID once Docker creates it.
    pub async fn set_pending_swap_new_id(
        &self,
        id: &str,
        new_id: &str,
    ) -> Result<(), PgSecretsError> {
        crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query("UPDATE pending_container_swaps SET new_id = $2 WHERE id = $1")
                .bind(id)
                .bind(new_id)
                .execute(pool)
                .await
                .map(|_| ())
        })?;
        Ok(())
    }

    /// Deletes a completed or recovered container swap record.
    pub async fn delete_pending_swap(&self, id: &str) -> Result<(), PgSecretsError> {
        crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query("DELETE FROM pending_container_swaps WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|_| ())
        })?;
        Ok(())
    }

    /// Lists all pending container swaps ordered by start time.
    pub async fn list_pending_swaps(&self) -> Result<Vec<PgPendingSwapRow>, PgSecretsError> {
        let rows = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_as::<_, PgPendingSwapRow>(
                "SELECT id, connector_id, host_name, container_name, old_id, new_id, aside_name, \
                 was_running, actor, started_unix \
                 FROM pending_container_swaps ORDER BY started_unix ASC, id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }
}
