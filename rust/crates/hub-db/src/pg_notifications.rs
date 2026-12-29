//! Notification channels, what was sent through them, and the phones that get push messages.

use serde_json::Value;
use sqlx::types::Json;

use crate::db_pool::DbPool;

/// Scope of the channel secrets in `encrypted_secrets`.
pub const CHANNEL_SCOPE: &str = "notification-channel";
/// Scope of the relay registrations in `encrypted_secrets`.
pub const PHONE_SCOPE: &str = "push-phone";

/// How many messages of a channel stay in its history.
const KEPT_PER_CHANNEL: i64 = 200;

const UPSERT_SECRET_SQL: &str = "INSERT INTO encrypted_secrets \
     (scope, name, version, ciphertext, created_unix, updated_unix) \
     VALUES ($1, $2, 1, $3, $4, $4) \
     ON CONFLICT (scope, name) DO UPDATE SET \
       ciphertext = EXCLUDED.ciphertext, updated_unix = EXCLUDED.updated_unix";

const DELETE_SECRET_SQL: &str = "DELETE FROM encrypted_secrets WHERE scope = $1 AND name = $2";

const UPSERT_DELIVERY_SQL: &str = "INSERT INTO notification_deliveries \
     (id, channel_id, message, status, error, attempts, is_test, created_unix, \
      updated_unix, next_try_unix) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
     ON CONFLICT (id) DO UPDATE SET \
       message = EXCLUDED.message, status = EXCLUDED.status, error = EXCLUDED.error, \
       attempts = EXCLUDED.attempts, updated_unix = EXCLUDED.updated_unix, \
       next_try_unix = EXCLUDED.next_try_unix";

/// Row from `notification_channels`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PgChannelRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub settings: Json<Value>,
    pub enabled: bool,
    pub level: String,
    pub device_ids: Json<Vec<String>>,
    pub group_ids: Json<Vec<String>>,
    pub progress: Json<Value>,
    pub created_by: String,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// Row from `notification_deliveries`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgNotificationRow {
    pub id: String,
    pub channel_id: String,
    pub message: String,
    pub status: String,
    pub error: String,
    pub attempts: i64,
    pub is_test: bool,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub next_try_unix: Option<i64>,
}

/// Row from `push_phones`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PgPhoneRow {
    pub device_id: String,
    pub user_id: String,
    pub environment: String,
    pub time_zone: String,
    pub preferences: Json<Value>,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// What happens to the saved secret of a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SealedSecret<'a> {
    Keep,
    Remove,
    Set(&'a [u8]),
}

#[derive(Debug, Clone)]
pub struct PgNotificationsRepo {
    pool: DbPool,
}

impl PgNotificationsRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    pub async fn list_channels(&self) -> Result<Vec<PgChannelRow>, sqlx::Error> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgChannelRow>(
                "SELECT id, name, kind, settings, enabled, level, device_ids, group_ids, progress, \
                 created_by, created_unix, updated_unix \
                 FROM notification_channels ORDER BY created_unix ASC, id ASC",
            )
            .fetch_all(pool)
            .await
        })
    }

    /// Adds a channel or changes it, together with its secret.
    pub async fn save_channel(
        &self,
        row: &PgChannelRow,
        secret: SealedSecret<'_>,
    ) -> Result<(), sqlx::Error> {
        crate::dispatch_tx!(&self.pool, |tx| {
            sqlx::query(
                "INSERT INTO notification_channels \
                 (id, name, kind, settings, enabled, level, device_ids, group_ids, progress, \
                  created_by, created_unix, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
                 ON CONFLICT (id) DO UPDATE SET \
                   name = EXCLUDED.name, settings = EXCLUDED.settings, \
                   enabled = EXCLUDED.enabled, level = EXCLUDED.level, \
                   device_ids = EXCLUDED.device_ids, group_ids = EXCLUDED.group_ids, \
                   progress = EXCLUDED.progress, updated_unix = EXCLUDED.updated_unix",
            )
            .bind(row.id.as_str())
            .bind(row.name.as_str())
            .bind(row.kind.as_str())
            .bind(&row.settings)
            .bind(row.enabled)
            .bind(row.level.as_str())
            .bind(&row.device_ids)
            .bind(&row.group_ids)
            .bind(&row.progress)
            .bind(row.created_by.as_str())
            .bind(row.created_unix)
            .bind(row.updated_unix)
            .execute(&mut *tx)
            .await?;
            match secret {
                SealedSecret::Keep => {}
                SealedSecret::Remove => {
                    sqlx::query(DELETE_SECRET_SQL)
                        .bind(CHANNEL_SCOPE)
                        .bind(row.id.as_str())
                        .execute(&mut *tx)
                        .await?;
                }
                SealedSecret::Set(sealed) => {
                    sqlx::query(UPSERT_SECRET_SQL)
                        .bind(CHANNEL_SCOPE)
                        .bind(row.id.as_str())
                        .bind(sealed)
                        .bind(row.updated_unix)
                        .execute(&mut *tx)
                        .await?;
                }
            }
            tx.commit().await
        })
    }

    /// Deletes a channel, its secret and its history.
    pub async fn delete_channel(&self, id: &str) -> Result<(), sqlx::Error> {
        crate::dispatch_tx!(&self.pool, |tx| {
            sqlx::query(DELETE_SECRET_SQL)
                .bind(CHANNEL_SCOPE)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM notification_channels WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await
        })
    }

    /// Saves what a channel still has to say together with the messages this changed, or
    /// neither. Does nothing for a channel that was deleted in the meantime.
    pub async fn save_progress(
        &self,
        channel_id: &str,
        progress: &Value,
        changed: &[PgNotificationRow],
        removed: &[String],
    ) -> Result<(), sqlx::Error> {
        crate::dispatch_tx!(&self.pool, |tx| {
            let found = sqlx::query("UPDATE notification_channels SET progress = $2 WHERE id = $1")
                .bind(channel_id)
                .bind(Json(progress))
                .execute(&mut *tx)
                .await?;
            if found.rows_affected() == 0 {
                return Ok(());
            }
            for row in changed {
                sqlx::query(UPSERT_DELIVERY_SQL)
                    .bind(row.id.as_str())
                    .bind(row.channel_id.as_str())
                    .bind(row.message.as_str())
                    .bind(row.status.as_str())
                    .bind(row.error.as_str())
                    .bind(row.attempts)
                    .bind(row.is_test)
                    .bind(row.created_unix)
                    .bind(row.updated_unix)
                    .bind(row.next_try_unix)
                    .execute(&mut *tx)
                    .await?;
            }
            for id in removed {
                sqlx::query("DELETE FROM notification_deliveries WHERE id = $1")
                    .bind(id.as_str())
                    .execute(&mut *tx)
                    .await?;
            }
            if !changed.is_empty() {
                sqlx::query(
                    "DELETE FROM notification_deliveries WHERE channel_id = $1 AND id NOT IN \
                     (SELECT id FROM notification_deliveries WHERE channel_id = $1 \
                      ORDER BY created_unix DESC, id DESC LIMIT $2)",
                )
                .bind(channel_id)
                .bind(KEPT_PER_CHANNEL)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await
        })
    }

    /// The newest messages of all channels, newest first.
    pub async fn list_deliveries(&self, limit: i64) -> Result<Vec<PgNotificationRow>, sqlx::Error> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgNotificationRow>(
                "SELECT id, channel_id, message, status, error, attempts, is_test, created_unix, \
                 updated_unix, next_try_unix \
                 FROM notification_deliveries ORDER BY created_unix DESC, id DESC LIMIT $1",
            )
            .bind(limit)
            .fetch_all(pool)
            .await
        })
    }

    pub async fn list_phones(&self) -> Result<Vec<PgPhoneRow>, sqlx::Error> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgPhoneRow>(
                "SELECT device_id, user_id, environment, time_zone, preferences, created_unix, \
                 updated_unix FROM push_phones ORDER BY device_id ASC",
            )
            .fetch_all(pool)
            .await
        })
    }

    /// Saves a phone together with its sealed relay registration.
    pub async fn save_phone(&self, row: &PgPhoneRow, sealed: &[u8]) -> Result<(), sqlx::Error> {
        crate::dispatch_tx!(&self.pool, |tx| {
            sqlx::query(
                "INSERT INTO push_phones \
                 (device_id, user_id, environment, time_zone, preferences, created_unix, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT (device_id) DO UPDATE SET \
                   user_id = EXCLUDED.user_id, environment = EXCLUDED.environment, \
                   time_zone = EXCLUDED.time_zone, preferences = EXCLUDED.preferences, \
                   updated_unix = EXCLUDED.updated_unix",
            )
            .bind(row.device_id.as_str())
            .bind(row.user_id.as_str())
            .bind(row.environment.as_str())
            .bind(row.time_zone.as_str())
            .bind(&row.preferences)
            .bind(row.created_unix)
            .bind(row.updated_unix)
            .execute(&mut *tx)
            .await?;
            sqlx::query(UPSERT_SECRET_SQL)
                .bind(PHONE_SCOPE)
                .bind(row.device_id.as_str())
                .bind(sealed)
                .bind(row.updated_unix)
                .execute(&mut *tx)
                .await?;
            tx.commit().await
        })
    }

    pub async fn delete_phone(&self, device_id: &str) -> Result<(), sqlx::Error> {
        crate::dispatch_tx!(&self.pool, |tx| {
            sqlx::query(DELETE_SECRET_SQL)
                .bind(PHONE_SCOPE)
                .bind(device_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM push_phones WHERE device_id = $1")
                .bind(device_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await
        })
    }

    /// Deletes every push phone owned by `user_id` together with its sealed relay registration.
    pub async fn delete_phones_for_user(&self, user_id: &str) -> Result<Vec<String>, sqlx::Error> {
        crate::dispatch_tx!(&self.pool, |tx| {
            let device_ids = sqlx::query_scalar::<_, String>(
                "DELETE FROM push_phones WHERE user_id = $1 RETURNING device_id",
            )
            .bind(user_id)
            .fetch_all(&mut *tx)
            .await?;
            for device_id in &device_ids {
                sqlx::query(DELETE_SECRET_SQL)
                    .bind(PHONE_SCOPE)
                    .bind(device_id.as_str())
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            Ok(device_ids)
        })
    }

    /// The sealed secrets of a scope as `(name, ciphertext)`.
    pub async fn sealed_secrets(&self, scope: &str) -> Result<Vec<(String, Vec<u8>)>, sqlx::Error> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, (String, Vec<u8>)>(
                "SELECT name, ciphertext FROM encrypted_secrets WHERE scope = $1",
            )
            .bind(scope)
            .fetch_all(pool)
            .await
        })
    }
}
