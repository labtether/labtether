//! Persistence repository for `users`, `sessions`, and `api_keys` (`0002_auth_users_apikeys.sql`).

use std::fmt;

use sqlx::types::Json;
use sqlx::{Postgres, Sqlite};

use crate::db_pool::DbPool;
use crate::pg_auth_rows::ApiKeyDbRow;
pub use crate::pg_auth_rows::{PgApiKeyRow, PgSessionRow, PgUserRow};
use crate::store::StoreError;

/// Persistence repository for users, sessions, and scoped API keys (PostgreSQL or SQLite).
#[derive(Clone)]
pub struct PgAuthRepo {
    pool: DbPool,
}

impl fmt::Debug for PgAuthRepo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgAuthRepo")
            .field("pool", &self.pool)
            .finish()
    }
}

impl PgAuthRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    pub fn pool(&self) -> &DbPool {
        &self.pool
    }

    /// Inserts a new user row into `users`. Fails on duplicate `id`/`username` or invalid role.
    pub async fn insert_user(&self, user: &PgUserRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO users \
                     (id, username, display_name, role, password_hash, disabled, created_unix, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(&user.id)
            .bind(&user.username)
            .bind(&user.display_name)
            .bind(&user.role)
            .bind(&user.password_hash)
            .bind(user.disabled)
            .bind(user.created_unix)
            .bind(user.updated_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Inserts a user, or replaces the stored account with the same `id`.
    pub async fn upsert_user(&self, user: &PgUserRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO users \
                     (id, username, display_name, role, password_hash, disabled, created_unix, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
                 ON CONFLICT (id) DO UPDATE SET username = EXCLUDED.username, \
                     display_name = EXCLUDED.display_name, role = EXCLUDED.role, \
                     password_hash = EXCLUDED.password_hash, disabled = EXCLUDED.disabled, \
                     updated_unix = EXCLUDED.updated_unix",
            )
            .bind(&user.id)
            .bind(&user.username)
            .bind(&user.display_name)
            .bind(&user.role)
            .bind(&user.password_hash)
            .bind(user.disabled)
            .bind(user.created_unix)
            .bind(user.updated_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Fetches a user by exact `username`.
    pub async fn get_user_by_username(
        &self,
        username: &str,
    ) -> Result<Option<PgUserRow>, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgUserRow>(
                "SELECT id, username, display_name, role, password_hash, disabled, created_unix, updated_unix \
                 FROM users \
                 WHERE username = $1",
            )
            .bind(username)
            .fetch_optional(pool)
            .await
        })?;
        Ok(row)
    }

    /// Fetches a user by `id`.
    pub async fn get_user_by_id(&self, id: &str) -> Result<Option<PgUserRow>, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgUserRow>(
                "SELECT id, username, display_name, role, password_hash, disabled, created_unix, updated_unix \
                 FROM users \
                 WHERE id = $1",
            )
            .bind(id)
            .fetch_optional(pool)
            .await
        })?;
        Ok(row)
    }

    /// Lists all users ordered deterministically by username and id.
    pub async fn list_users(&self) -> Result<Vec<PgUserRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgUserRow>(
                "SELECT id, username, display_name, role, password_hash, disabled, created_unix, updated_unix \
                 FROM users \
                 ORDER BY username ASC, id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Sets `users.disabled` and, when disabling, revokes all active sessions atomically.
    pub async fn set_user_disabled(
        &self,
        user_id: &str,
        disabled: bool,
        updated_unix: i64,
    ) -> Result<PgUserRow, StoreError> {
        let row = match &self.pool {
            DbPool::Postgres(pool) => {
                sqlx::query_as::<Postgres, PgUserRow>(
                    "WITH updated_user AS ( \
                         UPDATE users \
                         SET disabled = $2, updated_unix = $3 \
                         WHERE id = $1 \
                         RETURNING id, username, display_name, role, password_hash, disabled, created_unix, updated_unix \
                     ), revoked_sessions AS ( \
                         UPDATE sessions \
                         SET revoked = TRUE \
                         WHERE $2 = TRUE AND NOT revoked AND user_id IN (SELECT id FROM updated_user) \
                     ) \
                     SELECT id, username, display_name, role, password_hash, disabled, created_unix, updated_unix \
                     FROM updated_user",
                )
                .bind(user_id)
                .bind(disabled)
                .bind(updated_unix)
                .fetch_optional(pool)
                .await?
            }
            DbPool::Sqlite(pool) => {
                let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
                let row = sqlx::query_as::<Sqlite, PgUserRow>(
                    "UPDATE users \
                     SET disabled = $2, updated_unix = $3 \
                     WHERE id = $1 \
                     RETURNING id, username, display_name, role, password_hash, disabled, created_unix, updated_unix",
                )
                .bind(user_id)
                .bind(disabled)
                .bind(updated_unix)
                .fetch_optional(&mut *tx)
                .await?;
                if row.is_some() && disabled {
                    sqlx::query::<Sqlite>(
                        "UPDATE sessions SET revoked = TRUE WHERE user_id = $1 AND NOT revoked",
                    )
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
                row
            }
        };

        row.ok_or_else(|| StoreError::NotFound(user_id.to_owned()))
    }

    /// Inserts a new session row into `sessions`.
    pub async fn insert_session(&self, session: &PgSessionRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO sessions (token_hash, user_id, created_unix, expires_unix, revoked) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(&session.token_hash)
            .bind(&session.user_id)
            .bind(session.created_unix)
            .bind(session.expires_unix)
            .bind(session.revoked)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Fetches a session by `token_hash`.
    pub async fn get_session_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<PgSessionRow>, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgSessionRow>(
                "SELECT token_hash, user_id, created_unix, expires_unix, revoked \
                 FROM sessions \
                 WHERE token_hash = $1",
            )
            .bind(token_hash)
            .fetch_optional(pool)
            .await
        })?;
        Ok(row)
    }

    /// Lists sessions that are neither revoked nor expired at `now_unix`.
    pub async fn list_active_sessions(
        &self,
        now_unix: i64,
    ) -> Result<Vec<PgSessionRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgSessionRow>(
                "SELECT token_hash, user_id, created_unix, expires_unix, revoked \
                 FROM sessions \
                 WHERE NOT revoked AND expires_unix > $1",
            )
            .bind(now_unix)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Marks an active session as revoked. Returns `true` if a row transitioned to revoked.
    pub async fn revoke_session(&self, token_hash: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "UPDATE sessions \
                 SET revoked = TRUE \
                 WHERE token_hash = $1 AND NOT revoked",
            )
            .bind(token_hash)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Deletes all sessions whose `expires_unix` is at or before `now_unix`.
    pub async fn prune_expired_sessions(&self, now_unix: i64) -> Result<u64, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM sessions WHERE expires_unix <= $1")
                .bind(now_unix)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected)
    }

    /// Inserts a new scoped API key row into `api_keys`.
    pub async fn insert_api_key(&self, api_key: &PgApiKeyRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO api_keys \
                     (id, user_id, name, key_prefix, key_hash, scopes, created_unix, last_used_unix, expires_unix, revoked, role) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
            )
            .bind(&api_key.id)
            .bind(&api_key.user_id)
            .bind(&api_key.name)
            .bind(&api_key.key_prefix)
            .bind(&api_key.key_hash)
            .bind(Json(api_key.scopes.as_slice()))
            .bind(api_key.created_unix)
            .bind(api_key.last_used_unix)
            .bind(api_key.expires_unix)
            .bind(api_key.revoked)
            .bind(&api_key.role)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Fetches an API key by `key_hash`.
    pub async fn get_api_key_by_hash(
        &self,
        key_hash: &str,
    ) -> Result<Option<PgApiKeyRow>, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, ApiKeyDbRow>(
                "SELECT \
                     id, user_id, name, role, key_prefix, key_hash, scopes, \
                     created_unix, last_used_unix, expires_unix, revoked \
                 FROM api_keys \
                 WHERE key_hash = $1",
            )
            .bind(key_hash)
            .fetch_optional(pool)
            .await
        })?;
        Ok(row.map(PgApiKeyRow::from))
    }

    /// Lists all API keys across all users ordered by creation time and id.
    pub async fn list_api_keys(&self) -> Result<Vec<PgApiKeyRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, ApiKeyDbRow>(
                "SELECT \
                     id, user_id, name, role, key_prefix, key_hash, scopes, \
                     created_unix, last_used_unix, expires_unix, revoked \
                 FROM api_keys \
                 ORDER BY created_unix ASC, id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows.into_iter().map(PgApiKeyRow::from).collect())
    }

    /// Lists all API keys belonging to `user_id`, ordered by creation time and id.
    pub async fn list_api_keys_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PgApiKeyRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, ApiKeyDbRow>(
                "SELECT \
                     id, user_id, name, role, key_prefix, key_hash, scopes, \
                     created_unix, last_used_unix, expires_unix, revoked \
                 FROM api_keys \
                 WHERE user_id = $1 \
                 ORDER BY created_unix ASC, id ASC",
            )
            .bind(user_id)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows.into_iter().map(PgApiKeyRow::from).collect())
    }

    /// Updates `last_used_unix` for a non-revoked API key without moving the timestamp backward.
    pub async fn touch_api_key_last_used(
        &self,
        id: &str,
        last_used_unix: i64,
    ) -> Result<bool, StoreError> {
        let affected = match &self.pool {
            DbPool::Postgres(pool) => sqlx::query::<Postgres>(
                "UPDATE api_keys \
                 SET last_used_unix = GREATEST(COALESCE(last_used_unix, $2), $2) \
                 WHERE id = $1 AND NOT revoked",
            )
            .bind(id)
            .bind(last_used_unix)
            .execute(pool)
            .await?
            .rows_affected(),
            DbPool::Sqlite(pool) => sqlx::query::<Sqlite>(
                "UPDATE api_keys \
                 SET last_used_unix = MAX(COALESCE(last_used_unix, $2), $2) \
                 WHERE id = $1 AND NOT revoked",
            )
            .bind(id)
            .bind(last_used_unix)
            .execute(pool)
            .await?
            .rows_affected(),
        };
        Ok(affected > 0)
    }

    /// Deletes an API key row. Returns `false` when there was none.
    pub async fn delete_api_key(&self, id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM api_keys WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Marks an active API key as revoked. Returns `true` if a row transitioned to revoked.
    pub async fn revoke_api_key(&self, id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("UPDATE api_keys SET revoked = TRUE WHERE id = $1 AND NOT revoked")
                .bind(id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }
}
