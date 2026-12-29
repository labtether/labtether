//! Results of saved action runs and webhook deliveries, and removal of schedules and webhooks.

use sqlx::{Postgres, Sqlite};

use crate::db_pool::DbPool;
use crate::pg_automation::{PgAutomationRepo, PgJobRow, PgWebhookDeliveryRow};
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
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query(
                "UPDATE saved_actions \
                 SET last_run_unix = $2, last_run_status = $3, last_run_error = $4 \
                 WHERE id = $1",
            )
            .bind(&run.id)
            .bind(run.last_run_unix)
            .bind(&run.last_run_status)
            .bind(&run.last_run_error)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Lists the newest run of every saved action that has run.
    pub async fn list_action_last_runs(&self) -> Result<Vec<PgActionLastRun>, StoreError> {
        let rows = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_as::<_, PgActionLastRun>(
                "SELECT id, last_run_unix, last_run_status, last_run_error \
                 FROM saved_actions \
                 WHERE last_run_unix IS NOT NULL AND last_run_status IS NOT NULL",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Deletes a schedule. Returns `false` when it did not exist.
    pub async fn delete_schedule(&self, id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query("DELETE FROM schedules WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Deletes a webhook and its deliveries. Returns `false` when it did not exist.
    pub async fn delete_webhook(&self, id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query("DELETE FROM webhooks WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Turns a webhook on or off. Returns `false` when it does not exist.
    pub async fn set_webhook_enabled(
        &self,
        id: &str,
        enabled: bool,
        now_unix: i64,
    ) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query("UPDATE webhooks SET enabled = $2, updated_unix = $3 WHERE id = $1")
                .bind(id)
                .bind(enabled)
                .bind(now_unix)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Turns a webhook on or off and updates its creator ownership columns.
    pub async fn set_webhook_enabled_with_owner(
        &self,
        id: &str,
        enabled: bool,
        owner_user_id: Option<&str>,
        created_by_key_id: Option<&str>,
        now_unix: i64,
    ) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query(
                "UPDATE webhooks \
                 SET enabled = $2, owner_user_id = $3, created_by_key_id = $4, updated_unix = $5 \
                 WHERE id = $1",
            )
            .bind(id)
            .bind(enabled)
            .bind(owner_user_id)
            .bind(created_by_key_id)
            .bind(now_unix)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Stores when a webhook was last sent.
    pub async fn set_webhook_triggered(
        &self,
        id: &str,
        triggered_unix: i64,
    ) -> Result<bool, StoreError> {
        let affected = match self.pool() {
            DbPool::Postgres(pool) => sqlx::query::<Postgres>(
                "UPDATE webhooks \
                 SET last_triggered_unix = GREATEST(COALESCE(last_triggered_unix, $2), $2) \
                 WHERE id = $1",
            )
            .bind(id)
            .bind(triggered_unix)
            .execute(pool)
            .await?
            .rows_affected(),
            DbPool::Sqlite(pool) => sqlx::query::<Sqlite>(
                "UPDATE webhooks \
                 SET last_triggered_unix = MAX(COALESCE(last_triggered_unix, $2), $2) \
                 WHERE id = $1",
            )
            .bind(id)
            .bind(triggered_unix)
            .execute(pool)
            .await?
            .rows_affected(),
        };
        Ok(affected > 0)
    }

    /// Returns the newest finished delivery of every webhook.
    pub async fn list_last_webhook_deliveries(
        &self,
    ) -> Result<Vec<PgWebhookDeliveryRow>, StoreError> {
        let rows = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query_as::<_, PgWebhookDeliveryRow>(
                "WITH ranked AS ( \
                     SELECT \
                         id, webhook_id, event_type, payload, signature, status, attempt_count, \
                         max_attempts, http_status, last_error, next_attempt_unix, created_unix, \
                         updated_unix, delivered_unix, \
                         ROW_NUMBER() OVER ( \
                             PARTITION BY webhook_id ORDER BY updated_unix DESC, id DESC \
                         ) AS rn \
                     FROM webhook_deliveries \
                     WHERE attempt_count > 0 \
                 ) \
                 SELECT \
                     id, webhook_id, event_type, payload, signature, status, attempt_count, \
                     max_attempts, http_status, last_error, next_attempt_unix, created_unix, \
                     updated_unix, delivered_unix \
                 FROM ranked \
                 WHERE rn = 1 \
                 ORDER BY webhook_id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Deletes finished deliveries last touched before `cutoff_unix`.
    pub async fn prune_webhook_deliveries_before(
        &self,
        cutoff_unix: i64,
    ) -> Result<u64, StoreError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query(
                "DELETE FROM webhook_deliveries WHERE status <> 'pending' AND updated_unix < $1",
            )
            .bind(cutoff_unix)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected)
    }

    pub async fn enqueue_job(&self, job: &PgJobRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query(
                "INSERT INTO job_queue (id, kind, priority, status, payload, attempts, max_attempts, \
                     last_error, available_unix, locked_unix, lock_token, completed_unix, \
                     cancelled_unix, created_unix, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
            )
            .bind(&job.id)
            .bind(&job.kind)
            .bind(job.priority)
            .bind(&job.status)
            .bind(&job.payload)
            .bind(job.attempts)
            .bind(job.max_attempts)
            .bind(&job.last_error)
            .bind(job.available_unix)
            .bind(job.locked_unix)
            .bind(&job.lock_token)
            .bind(job.completed_unix)
            .bind(job.cancelled_unix)
            .bind(job.created_unix)
            .bind(job.updated_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Atomically claims the highest-priority ready job.
    pub async fn claim_next_job(
        &self,
        now_unix: i64,
        lease_token: &str,
    ) -> Result<Option<PgJobRow>, StoreError> {
        let row = match self.pool() {
            DbPool::Postgres(pool) => {
                sqlx::query_as::<Postgres, PgJobRow>(
                    "WITH candidate AS ( \
                         SELECT id FROM job_queue \
                         WHERE status = 'queued' AND available_unix <= $1 \
                         ORDER BY priority DESC, available_unix ASC, created_unix ASC, id ASC \
                         LIMIT 1 FOR UPDATE SKIP LOCKED \
                     ) \
                     UPDATE job_queue AS j \
                     SET status = 'running', attempts = j.attempts + 1, locked_unix = $1, \
                         lock_token = $2, updated_unix = $1 \
                     FROM candidate WHERE j.id = candidate.id \
                     RETURNING j.id, j.kind, j.priority, j.status, j.payload, j.attempts, j.max_attempts, \
                         j.last_error, j.available_unix, j.locked_unix, j.lock_token, j.completed_unix, \
                         j.cancelled_unix, j.created_unix, j.updated_unix",
                )
                .bind(now_unix)
                .bind(lease_token)
                .fetch_optional(pool)
                .await?
            }
            DbPool::Sqlite(pool) => {
                let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
                let row = sqlx::query_as::<Sqlite, PgJobRow>(
                    "UPDATE job_queue \
                     SET status = 'running', attempts = attempts + 1, locked_unix = $1, \
                         lock_token = $2, updated_unix = $1 \
                     WHERE id = ( \
                         SELECT id FROM job_queue \
                         WHERE status = 'queued' AND available_unix <= $1 \
                         ORDER BY priority DESC, available_unix ASC, created_unix ASC, id ASC \
                         LIMIT 1 \
                     ) \
                     RETURNING id, kind, priority, status, payload, attempts, max_attempts, \
                         last_error, available_unix, locked_unix, lock_token, completed_unix, \
                         cancelled_unix, created_unix, updated_unix",
                )
                .bind(now_unix)
                .bind(lease_token)
                .fetch_optional(&mut *tx)
                .await?;
                tx.commit().await?;
                row
            }
        };
        Ok(row)
    }

    pub async fn complete_job(
        &self,
        id: &str,
        lease_token: &str,
        now_unix: i64,
    ) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query(
                "UPDATE job_queue SET status = 'succeeded', locked_unix = NULL, lock_token = NULL, \
                     completed_unix = $3, updated_unix = $3 \
                 WHERE id = $1 AND status = 'running' AND lock_token = $2",
            )
            .bind(id)
            .bind(lease_token)
            .bind(now_unix)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Fails a leased job, re-queuing it when `retry_at_unix` is set and attempts remain.
    pub async fn fail_job(
        &self,
        id: &str,
        lease_token: &str,
        error: &str,
        retry_at_unix: Option<i64>,
        now_unix: i64,
    ) -> Result<bool, StoreError> {
        let affected = match retry_at_unix {
            Some(retry_at) => crate::dispatch_pool!(self.pool(), |pool| {
                sqlx::query(
                    "UPDATE job_queue \
                     SET status = CASE WHEN attempts < max_attempts THEN 'queued' ELSE 'failed' END, \
                         available_unix = CASE WHEN attempts < max_attempts THEN $4 ELSE available_unix END, \
                         last_error = $3, locked_unix = NULL, lock_token = NULL, \
                         completed_unix = CASE WHEN attempts < max_attempts THEN NULL ELSE $5 END, \
                         updated_unix = $5 \
                     WHERE id = $1 AND status = 'running' AND lock_token = $2",
                )
                .bind(id)
                .bind(lease_token)
                .bind(error)
                .bind(retry_at)
                .bind(now_unix)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
            })?,
            None => crate::dispatch_pool!(self.pool(), |pool| {
                sqlx::query(
                    "UPDATE job_queue \
                     SET status = 'failed', last_error = $3, locked_unix = NULL, lock_token = NULL, \
                         completed_unix = $4, updated_unix = $4 \
                     WHERE id = $1 AND status = 'running' AND lock_token = $2",
                )
                .bind(id)
                .bind(lease_token)
                .bind(error)
                .bind(now_unix)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
            })?,
        };
        Ok(affected > 0)
    }

    pub async fn list_jobs(
        &self,
        status_filter: Option<&str>,
    ) -> Result<Vec<PgJobRow>, StoreError> {
        let rows = match status_filter {
            Some(status) => crate::dispatch_pool!(self.pool(), |pool| {
                sqlx::query_as::<_, PgJobRow>(
                    "SELECT id, kind, priority, status, payload, attempts, max_attempts, last_error, \
                         available_unix, locked_unix, lock_token, completed_unix, cancelled_unix, \
                         created_unix, updated_unix \
                     FROM job_queue \
                     WHERE status = $1 \
                     ORDER BY priority DESC, available_unix ASC, created_unix ASC, id ASC",
                )
                .bind(status)
                .fetch_all(pool)
                .await
            })?,
            None => crate::dispatch_pool!(self.pool(), |pool| {
                sqlx::query_as::<_, PgJobRow>(
                    "SELECT id, kind, priority, status, payload, attempts, max_attempts, last_error, \
                         available_unix, locked_unix, lock_token, completed_unix, cancelled_unix, \
                         created_unix, updated_unix \
                     FROM job_queue \
                     ORDER BY priority DESC, available_unix ASC, created_unix ASC, id ASC",
                )
                .fetch_all(pool)
                .await
            })?,
        };
        Ok(rows)
    }
}
