//! Results of saved action runs and webhook deliveries, and removal of schedules and webhooks.

use sqlx::Postgres;

use crate::pg_automation::{PgAutomationRepo, PgWebhookDeliveryRow};
use crate::store::StoreError;

/// When a saved action last ran and how it ended.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgActionLastRun {
    pub id: String,
    pub last_run_unix: i64,
    pub last_run_status: String,
    pub last_run_error: Option<String>,
}

impl PgAutomationRepo {
    /// Stores the result of the newest run of a saved action.
    pub async fn set_action_last_run(&self, run: &PgActionLastRun) -> Result<bool, StoreError> {
        let result = sqlx::query::<Postgres>(
            "UPDATE saved_actions \
             SET last_run_unix = $2, last_run_status = $3, last_run_error = $4 \
             WHERE id = $1",
        )
        .bind(&run.id)
        .bind(run.last_run_unix)
        .bind(&run.last_run_status)
        .bind(&run.last_run_error)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Lists the newest run of every saved action that has run.
    pub async fn list_action_last_runs(&self) -> Result<Vec<PgActionLastRun>, StoreError> {
        let rows = sqlx::query_as::<Postgres, PgActionLastRun>(
            "SELECT id, last_run_unix, last_run_status, last_run_error \
             FROM saved_actions \
             WHERE last_run_unix IS NOT NULL AND last_run_status IS NOT NULL",
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows)
    }

    /// Deletes a schedule. Returns `false` when it did not exist.
    pub async fn delete_schedule(&self, id: &str) -> Result<bool, StoreError> {
        let result = sqlx::query::<Postgres>("DELETE FROM schedules WHERE id = $1")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Deletes a webhook and its deliveries. Returns `false` when it did not exist.
    pub async fn delete_webhook(&self, id: &str) -> Result<bool, StoreError> {
        let result = sqlx::query::<Postgres>("DELETE FROM webhooks WHERE id = $1")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Turns a webhook on or off. Returns `false` when it does not exist.
    pub async fn set_webhook_enabled(
        &self,
        id: &str,
        enabled: bool,
        now_unix: i64,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query::<Postgres>(
            "UPDATE webhooks SET enabled = $2, updated_unix = $3 WHERE id = $1",
        )
        .bind(id)
        .bind(enabled)
        .bind(now_unix)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Stores when a webhook was last sent.
    pub async fn set_webhook_triggered(
        &self,
        id: &str,
        triggered_unix: i64,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query::<Postgres>(
            "UPDATE webhooks \
             SET last_triggered_unix = GREATEST(COALESCE(last_triggered_unix, $2), $2) \
             WHERE id = $1",
        )
        .bind(id)
        .bind(triggered_unix)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Returns the newest finished delivery of every webhook.
    pub async fn list_last_webhook_deliveries(
        &self,
    ) -> Result<Vec<PgWebhookDeliveryRow>, StoreError> {
        let rows = sqlx::query_as::<Postgres, PgWebhookDeliveryRow>(
            "SELECT DISTINCT ON (webhook_id) \
                 id, webhook_id, event_type, payload, signature, status, attempt_count, \
                 max_attempts, http_status, last_error, next_attempt_unix, created_unix, \
                 updated_unix, delivered_unix \
             FROM webhook_deliveries \
             WHERE attempt_count > 0 \
             ORDER BY webhook_id ASC, updated_unix DESC, id DESC",
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows)
    }

    /// Deletes finished deliveries last touched before `cutoff_unix`.
    pub async fn prune_webhook_deliveries_before(
        &self,
        cutoff_unix: i64,
    ) -> Result<u64, StoreError> {
        let result = sqlx::query::<Postgres>(
            "DELETE FROM webhook_deliveries WHERE status <> 'pending' AND updated_unix < $1",
        )
        .bind(cutoff_unix)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected())
    }
}
