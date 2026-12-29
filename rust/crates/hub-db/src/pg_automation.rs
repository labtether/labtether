//! PostgreSQL persistence for saved actions, schedules, webhooks, deliveries, and the job queue.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;

use crate::db_pool::DbPool;
use crate::store::StoreError;

/// Row mapping for the `saved_actions` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgSavedActionRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Value,
    pub created_by: String,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// Row mapping for the `schedules` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgScheduleRow {
    pub id: String,
    pub name: String,
    pub spec_kind: String,
    pub spec_value: String,
    pub action_id: Option<String>,
    pub command: String,
    #[sqlx(json)]
    pub targets: Vec<String>,
    pub group_id: Option<String>,
    pub enabled: bool,
    pub created_by: String,
    #[serde(default)]
    pub owner_user_id: Option<String>,
    #[serde(default)]
    pub created_by_key_id: Option<String>,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub last_run_unix: Option<i64>,
    pub next_run_unix: Option<i64>,
    pub last_run_status: String,
    pub last_error: String,
    pub last_run_job_id: Option<String>,
}

/// Row mapping for the `webhooks` table. `url` and `secret_ciphertext` are redacted in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgWebhookRow {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing)]
    pub secret_ciphertext: String,
    #[sqlx(json)]
    pub events: Vec<String>,
    pub allow_private: bool,
    pub enabled: bool,
    pub max_attempts: i32,
    pub created_by: String,
    #[serde(default)]
    pub owner_user_id: Option<String>,
    #[serde(default)]
    pub created_by_key_id: Option<String>,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub last_triggered_unix: Option<i64>,
}

impl fmt::Debug for PgWebhookRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWebhookRow")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("url", &"[REDACTED]")
            .field("secret_ciphertext", &"[REDACTED]")
            .field("events", &self.events)
            .field("allow_private", &self.allow_private)
            .field("enabled", &self.enabled)
            .field("max_attempts", &self.max_attempts)
            .field("created_by", &self.created_by)
            .field("created_unix", &self.created_unix)
            .field("updated_unix", &self.updated_unix)
            .field("last_triggered_unix", &self.last_triggered_unix)
            .finish()
    }
}

/// Row mapping for the `webhook_deliveries` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgWebhookDeliveryRow {
    pub id: String,
    pub webhook_id: String,
    pub event_type: String,
    pub payload: Value,
    pub signature: String,
    pub status: String,
    pub attempt_count: i32,
    pub max_attempts: i32,
    pub http_status: Option<i32>,
    pub last_error: String,
    pub next_attempt_unix: i64,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub delivered_unix: Option<i64>,
}

/// Row mapping for the `job_queue` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgJobRow {
    pub id: String,
    pub kind: String,
    pub priority: i16,
    pub status: String,
    pub payload: Value,
    pub attempts: i32,
    pub max_attempts: i32,
    pub last_error: String,
    pub available_unix: i64,
    pub locked_unix: Option<i64>,
    #[serde(default, skip_serializing)]
    pub lock_token: Option<String>,
    pub completed_unix: Option<i64>,
    pub cancelled_unix: Option<i64>,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// Repository for automation tables defined in `0006_automation_jobs.sql` (PG or SQLite).
#[derive(Clone)]
pub struct PgAutomationRepo {
    pool: DbPool,
}

impl fmt::Debug for PgAutomationRepo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgAutomationRepo")
            .field("pool", &self.pool)
            .finish()
    }
}

impl PgAutomationRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    pub fn pool(&self) -> &DbPool {
        &self.pool
    }

    pub async fn upsert_saved_action(&self, action: &PgSavedActionRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO saved_actions (id, name, description, steps, created_by, created_unix, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, description = EXCLUDED.description, \
                     steps = EXCLUDED.steps, created_by = EXCLUDED.created_by, updated_unix = EXCLUDED.updated_unix",
            )
            .bind(&action.id)
            .bind(&action.name)
            .bind(&action.description)
            .bind(&action.steps)
            .bind(&action.created_by)
            .bind(action.created_unix)
            .bind(action.updated_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    pub async fn list_saved_actions(&self) -> Result<Vec<PgSavedActionRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgSavedActionRow>(
                "SELECT id, name, description, steps, created_by, created_unix, updated_unix \
                 FROM saved_actions ORDER BY created_unix DESC, id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    pub async fn delete_saved_action(&self, id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM saved_actions WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    pub async fn upsert_schedule(&self, schedule: &PgScheduleRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO schedules (id, name, spec_kind, spec_value, action_id, command, targets, \
                     group_id, enabled, created_by, owner_user_id, created_by_key_id, created_unix, \
                     updated_unix, last_run_unix, next_run_unix, last_run_status, last_error, \
                     last_run_job_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19) \
                 ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, spec_kind = EXCLUDED.spec_kind, \
                     spec_value = EXCLUDED.spec_value, action_id = EXCLUDED.action_id, \
                     command = EXCLUDED.command, targets = EXCLUDED.targets, group_id = EXCLUDED.group_id, \
                     enabled = EXCLUDED.enabled, created_by = EXCLUDED.created_by, \
                     owner_user_id = EXCLUDED.owner_user_id, \
                     created_by_key_id = EXCLUDED.created_by_key_id, \
                     updated_unix = EXCLUDED.updated_unix, last_run_unix = EXCLUDED.last_run_unix, \
                     next_run_unix = EXCLUDED.next_run_unix, last_run_status = EXCLUDED.last_run_status, \
                     last_error = EXCLUDED.last_error, last_run_job_id = EXCLUDED.last_run_job_id",
            )
            .bind(&schedule.id)
            .bind(&schedule.name)
            .bind(&schedule.spec_kind)
            .bind(&schedule.spec_value)
            .bind(&schedule.action_id)
            .bind(&schedule.command)
            .bind(Json(&schedule.targets))
            .bind(&schedule.group_id)
            .bind(schedule.enabled)
            .bind(&schedule.created_by)
            .bind(&schedule.owner_user_id)
            .bind(&schedule.created_by_key_id)
            .bind(schedule.created_unix)
            .bind(schedule.updated_unix)
            .bind(schedule.last_run_unix)
            .bind(schedule.next_run_unix)
            .bind(&schedule.last_run_status)
            .bind(&schedule.last_error)
            .bind(&schedule.last_run_job_id)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    pub async fn list_schedules(&self) -> Result<Vec<PgScheduleRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgScheduleRow>(
                "SELECT id, name, spec_kind, spec_value, action_id, command, targets, group_id, \
                     enabled, created_by, owner_user_id, created_by_key_id, created_unix, \
                     updated_unix, last_run_unix, next_run_unix, last_run_status, last_error, \
                     last_run_job_id \
                 FROM schedules \
                 ORDER BY created_unix DESC, id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    pub async fn list_due_schedules(
        &self,
        now_unix: i64,
    ) -> Result<Vec<PgScheduleRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgScheduleRow>(
                "SELECT id, name, spec_kind, spec_value, action_id, command, targets, group_id, \
                     enabled, created_by, owner_user_id, created_by_key_id, created_unix, \
                     updated_unix, last_run_unix, next_run_unix, last_run_status, last_error, \
                     last_run_job_id \
                 FROM schedules \
                 WHERE enabled = TRUE AND next_run_unix IS NOT NULL AND next_run_unix <= $1 \
                 ORDER BY next_run_unix ASC, id ASC",
            )
            .bind(now_unix)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    pub async fn advance_schedule_next_run(
        &self,
        id: &str,
        next_run_unix: i64,
        last_run_unix: i64,
    ) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "UPDATE schedules SET next_run_unix = $2, last_run_unix = $3, updated_unix = $3 \
                 WHERE id = $1",
            )
            .bind(id)
            .bind(next_run_unix)
            .bind(last_run_unix)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    pub async fn upsert_webhook(&self, webhook: &PgWebhookRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO webhooks (id, name, url, secret_ciphertext, events, allow_private, \
                     enabled, max_attempts, created_by, owner_user_id, created_by_key_id, \
                     created_unix, updated_unix, last_triggered_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
                 ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, url = EXCLUDED.url, \
                     secret_ciphertext = EXCLUDED.secret_ciphertext, events = EXCLUDED.events, \
                     allow_private = EXCLUDED.allow_private, enabled = EXCLUDED.enabled, \
                     max_attempts = EXCLUDED.max_attempts, created_by = EXCLUDED.created_by, \
                     owner_user_id = EXCLUDED.owner_user_id, \
                     created_by_key_id = EXCLUDED.created_by_key_id, \
                     updated_unix = EXCLUDED.updated_unix, last_triggered_unix = EXCLUDED.last_triggered_unix",
            )
            .bind(&webhook.id)
            .bind(&webhook.name)
            .bind(&webhook.url)
            .bind(&webhook.secret_ciphertext)
            .bind(Json(&webhook.events))
            .bind(webhook.allow_private)
            .bind(webhook.enabled)
            .bind(webhook.max_attempts)
            .bind(&webhook.created_by)
            .bind(&webhook.owner_user_id)
            .bind(&webhook.created_by_key_id)
            .bind(webhook.created_unix)
            .bind(webhook.updated_unix)
            .bind(webhook.last_triggered_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Replaces the stored secret of a webhook, unless it changed in the meantime.
    pub async fn replace_webhook_secret(
        &self,
        id: &str,
        old: &str,
        new: &str,
    ) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "UPDATE webhooks SET secret_ciphertext = $3 WHERE id = $1 AND secret_ciphertext = $2",
            )
            .bind(id)
            .bind(old)
            .bind(new)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    pub async fn list_webhooks(&self) -> Result<Vec<PgWebhookRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgWebhookRow>(
                "SELECT id, name, url, secret_ciphertext, events, allow_private, enabled, \
                     max_attempts, created_by, owner_user_id, created_by_key_id, created_unix, \
                     updated_unix, last_triggered_unix \
                 FROM webhooks ORDER BY created_unix DESC, id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    pub async fn list_pending_webhook_deliveries(
        &self,
        now_unix: i64,
        limit: i64,
    ) -> Result<Vec<PgWebhookDeliveryRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgWebhookDeliveryRow>(
                "SELECT id, webhook_id, event_type, payload, signature, status, attempt_count, \
                     max_attempts, http_status, last_error, next_attempt_unix, created_unix, \
                     updated_unix, delivered_unix \
                 FROM webhook_deliveries \
                 WHERE status = 'pending' AND next_attempt_unix <= $1 \
                 ORDER BY next_attempt_unix ASC, created_unix ASC \
                 LIMIT $2",
            )
            .bind(now_unix)
            .bind(limit.max(1))
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    pub async fn record_webhook_delivery(
        &self,
        delivery: &PgWebhookDeliveryRow,
    ) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO webhook_deliveries (id, webhook_id, event_type, payload, signature, \
                     status, attempt_count, max_attempts, http_status, last_error, next_attempt_unix, \
                     created_unix, updated_unix, delivered_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
                 ON CONFLICT (id) DO UPDATE SET signature = EXCLUDED.signature, \
                     status = EXCLUDED.status, attempt_count = EXCLUDED.attempt_count, \
                     max_attempts = EXCLUDED.max_attempts, http_status = EXCLUDED.http_status, \
                     last_error = EXCLUDED.last_error, next_attempt_unix = EXCLUDED.next_attempt_unix, \
                     updated_unix = EXCLUDED.updated_unix, delivered_unix = EXCLUDED.delivered_unix",
            )
            .bind(&delivery.id)
            .bind(&delivery.webhook_id)
            .bind(&delivery.event_type)
            .bind(&delivery.payload)
            .bind(&delivery.signature)
            .bind(&delivery.status)
            .bind(delivery.attempt_count)
            .bind(delivery.max_attempts)
            .bind(delivery.http_status)
            .bind(&delivery.last_error)
            .bind(delivery.next_attempt_unix)
            .bind(delivery.created_unix)
            .bind(delivery.updated_unix)
            .bind(delivery.delivered_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::PgWebhookRow;

    /// Risk: logging webhook rows could expose encrypted signing secrets in debug output or JSON,
    /// or the address, which often has a token in it.
    #[test]
    fn webhook_row_redacts_secret_ciphertext() {
        let row = PgWebhookRow {
            id: "wh-01".to_owned(),
            name: "Alerts".to_owned(),
            url: "https://hooks.example.com/url-token".to_owned(),
            secret_ciphertext: "enc-v1:super-secret-value".to_owned(),
            events: vec!["alert.opened".to_owned()],
            allow_private: false,
            enabled: true,
            max_attempts: 5,
            created_by: "admin-01".to_owned(),
            owner_user_id: Some("usr-1".to_owned()),
            created_by_key_id: Some("key-1".to_owned()),
            created_unix: 1_700_000_000,
            updated_unix: 1_700_000_000,
            last_triggered_unix: None,
        };
        let debug_text = format!("{row:?}");
        assert!(!debug_text.contains("enc-v1:super-secret-value"));
        assert!(!debug_text.contains("url-token"));
        assert!(debug_text.contains("[REDACTED]"));

        let json_text = serde_json::to_string(&row).expect("serialize webhook row");
        assert!(!json_text.contains("enc-v1:super-secret-value"));
        assert!(!json_text.contains("secret_ciphertext"));
    }
}
