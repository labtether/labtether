//! PostgreSQL repository for `users`, `sessions`, and `api_keys` (`0002_auth_users_apikeys.sql`).

use std::fmt;

use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::{PgPool, Postgres};

use crate::store::StoreError;

/// Row model matching the `users` table in `0002_auth_users_apikeys.sql`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgUserRow {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub disabled: bool,
    pub created_unix: i64,
    pub updated_unix: i64,
}

impl fmt::Debug for PgUserRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgUserRow")
            .field("id", &self.id)
            .field("username", &self.username)
            .field("display_name", &self.display_name)
            .field("role", &self.role)
            .field("password_hash", &"[redacted]")
            .field("disabled", &self.disabled)
            .field("created_unix", &self.created_unix)
            .field("updated_unix", &self.updated_unix)
            .finish()
    }
}

/// Row model matching the `sessions` table in `0002_auth_users_apikeys.sql`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgSessionRow {
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub user_id: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub revoked: bool,
}

impl fmt::Debug for PgSessionRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgSessionRow")
            .field("token_hash", &"[redacted]")
            .field("user_id", &self.user_id)
            .field("created_unix", &self.created_unix)
            .field("expires_unix", &self.expires_unix)
            .field("revoked", &self.revoked)
            .finish()
    }
}

/// Row model matching the `api_keys` table in `0002_auth_users_apikeys.sql`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgApiKeyRow {
    pub id: String,
    pub user_id: String,
    pub name: String,
    /// `None` for a row written before API keys worked. Such a key is never accepted.
    #[serde(default)]
    pub role: Option<String>,
    pub key_prefix: String,
    #[serde(skip_serializing)]
    pub key_hash: String,
    pub scopes: Vec<String>,
    pub created_unix: i64,
    pub last_used_unix: Option<i64>,
    pub expires_unix: Option<i64>,
    pub revoked: bool,
}

impl fmt::Debug for PgApiKeyRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgApiKeyRow")
            .field("id", &self.id)
            .field("user_id", &self.user_id)
            .field("name", &self.name)
            .field("role", &self.role)
            .field("key_prefix", &self.key_prefix)
            .field("key_hash", &"[redacted]")
            .field("scopes", &self.scopes)
            .field("created_unix", &self.created_unix)
            .field("last_used_unix", &self.last_used_unix)
            .field("expires_unix", &self.expires_unix)
            .field("revoked", &self.revoked)
            .finish()
    }
}

#[derive(sqlx::FromRow)]
struct ApiKeyDbRow {
    id: String,
    user_id: String,
    name: String,
    role: Option<String>,
    key_prefix: String,
    key_hash: String,
    scopes: Json<Vec<String>>,
    created_unix: i64,
    last_used_unix: Option<i64>,
    expires_unix: Option<i64>,
    revoked: bool,
}

impl From<ApiKeyDbRow> for PgApiKeyRow {
    fn from(row: ApiKeyDbRow) -> Self {
        Self {
            id: row.id,
            user_id: row.user_id,
            name: row.name,
            role: row.role,
            key_prefix: row.key_prefix,
            key_hash: row.key_hash,
            scopes: row.scopes.0,
            created_unix: row.created_unix,
            last_used_unix: row.last_used_unix,
            expires_unix: row.expires_unix,
            revoked: row.revoked,
        }
    }
}

/// PostgreSQL persistence repository for users, sessions, and scoped API keys.
#[derive(Clone)]
pub struct PgAuthRepo {
    pool: PgPool,
}

impl fmt::Debug for PgAuthRepo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgAuthRepo")
            .field("pool_size", &self.pool.size())
            .finish()
    }
}

impl PgAuthRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Inserts a new user row into `users`. Fails on duplicate `id`/`username` or invalid role.
    pub async fn insert_user(&self, user: &PgUserRow) -> Result<(), StoreError> {
        sqlx::query::<Postgres>(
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
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Inserts a user, or replaces the stored account with the same `id`.
    pub async fn upsert_user(&self, user: &PgUserRow) -> Result<(), StoreError> {
        sqlx::query::<Postgres>(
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
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Fetches a user by exact `username`.
    pub async fn get_user_by_username(
        &self,
        username: &str,
    ) -> Result<Option<PgUserRow>, StoreError> {
        let row = sqlx::query_as::<Postgres, PgUserRow>(
            "SELECT id, username, display_name, role, password_hash, disabled, created_unix, updated_unix \
             FROM users \
             WHERE username = $1",
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Fetches a user by `id`.
    pub async fn get_user_by_id(&self, id: &str) -> Result<Option<PgUserRow>, StoreError> {
        let row = sqlx::query_as::<Postgres, PgUserRow>(
            "SELECT id, username, display_name, role, password_hash, disabled, created_unix, updated_unix \
             FROM users \
             WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Lists all users ordered deterministically by username and id.
    pub async fn list_users(&self) -> Result<Vec<PgUserRow>, StoreError> {
        let rows = sqlx::query_as::<Postgres, PgUserRow>(
            "SELECT id, username, display_name, role, password_hash, disabled, created_unix, updated_unix \
             FROM users \
             ORDER BY username ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Sets `users.disabled` and, when disabling, revokes all active sessions in a single CTE.
    pub async fn set_user_disabled(
        &self,
        user_id: &str,
        disabled: bool,
        updated_unix: i64,
    ) -> Result<PgUserRow, StoreError> {
        let row = sqlx::query_as::<Postgres, PgUserRow>(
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
        .fetch_optional(&self.pool)
        .await?;

        row.ok_or_else(|| StoreError::NotFound(user_id.to_owned()))
    }

    /// Inserts a new session row into `sessions`.
    pub async fn insert_session(&self, session: &PgSessionRow) -> Result<(), StoreError> {
        sqlx::query::<Postgres>(
            "INSERT INTO sessions (token_hash, user_id, created_unix, expires_unix, revoked) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&session.token_hash)
        .bind(&session.user_id)
        .bind(session.created_unix)
        .bind(session.expires_unix)
        .bind(session.revoked)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Fetches a session by `token_hash`.
    pub async fn get_session_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<PgSessionRow>, StoreError> {
        let row = sqlx::query_as::<Postgres, PgSessionRow>(
            "SELECT token_hash, user_id, created_unix, expires_unix, revoked \
             FROM sessions \
             WHERE token_hash = $1",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Lists sessions that are neither revoked nor expired at `now_unix`.
    pub async fn list_active_sessions(
        &self,
        now_unix: i64,
    ) -> Result<Vec<PgSessionRow>, StoreError> {
        let rows = sqlx::query_as::<Postgres, PgSessionRow>(
            "SELECT token_hash, user_id, created_unix, expires_unix, revoked \
             FROM sessions \
             WHERE NOT revoked AND expires_unix > $1",
        )
        .bind(now_unix)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Marks an active session as revoked. Returns `true` if a row transitioned to revoked.
    pub async fn revoke_session(&self, token_hash: &str) -> Result<bool, StoreError> {
        let result = sqlx::query::<Postgres>(
            "UPDATE sessions \
             SET revoked = TRUE \
             WHERE token_hash = $1 AND NOT revoked",
        )
        .bind(token_hash)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Deletes all sessions whose `expires_unix` is at or before `now_unix`.
    pub async fn prune_expired_sessions(&self, now_unix: i64) -> Result<u64, StoreError> {
        let result = sqlx::query::<Postgres>(
            "DELETE FROM sessions \
             WHERE expires_unix <= $1",
        )
        .bind(now_unix)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Inserts a new scoped API key row into `api_keys`.
    pub async fn insert_api_key(&self, api_key: &PgApiKeyRow) -> Result<(), StoreError> {
        sqlx::query::<Postgres>(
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
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Fetches an API key by `key_hash`.
    pub async fn get_api_key_by_hash(
        &self,
        key_hash: &str,
    ) -> Result<Option<PgApiKeyRow>, StoreError> {
        let row = sqlx::query_as::<Postgres, ApiKeyDbRow>(
            "SELECT \
                 id, user_id, name, role, key_prefix, key_hash, scopes, \
                 created_unix, last_used_unix, expires_unix, revoked \
             FROM api_keys \
             WHERE key_hash = $1",
        )
        .bind(key_hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(PgApiKeyRow::from))
    }

    /// Lists all API keys across all users ordered by creation time and id.
    pub async fn list_api_keys(&self) -> Result<Vec<PgApiKeyRow>, StoreError> {
        let rows = sqlx::query_as::<Postgres, ApiKeyDbRow>(
            "SELECT \
                 id, user_id, name, role, key_prefix, key_hash, scopes, \
                 created_unix, last_used_unix, expires_unix, revoked \
             FROM api_keys \
             ORDER BY created_unix ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(PgApiKeyRow::from).collect())
    }

    /// Lists all API keys belonging to `user_id`, ordered by creation time and id.
    pub async fn list_api_keys_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PgApiKeyRow>, StoreError> {
        let rows = sqlx::query_as::<Postgres, ApiKeyDbRow>(
            "SELECT \
                 id, user_id, name, role, key_prefix, key_hash, scopes, \
                 created_unix, last_used_unix, expires_unix, revoked \
             FROM api_keys \
             WHERE user_id = $1 \
             ORDER BY created_unix ASC, id ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(PgApiKeyRow::from).collect())
    }

    /// Updates `last_used_unix` for a non-revoked API key without moving the timestamp backward.
    pub async fn touch_api_key_last_used(
        &self,
        id: &str,
        last_used_unix: i64,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query::<Postgres>(
            "UPDATE api_keys \
             SET last_used_unix = GREATEST(COALESCE(last_used_unix, $2), $2) \
             WHERE id = $1 AND NOT revoked",
        )
        .bind(id)
        .bind(last_used_unix)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Deletes an API key row. Returns `false` when there was none.
    pub async fn delete_api_key(&self, id: &str) -> Result<bool, StoreError> {
        let result = sqlx::query::<Postgres>("DELETE FROM api_keys WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Marks an active API key as revoked. Returns `true` if a row transitioned to revoked.
    pub async fn revoke_api_key(&self, id: &str) -> Result<bool, StoreError> {
        let result = sqlx::query::<Postgres>(
            "UPDATE api_keys \
             SET revoked = TRUE \
             WHERE id = $1 AND NOT revoked",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::{PgApiKeyRow, PgSessionRow, PgUserRow};

    /// Risk: credential hashes written to logs or serialized JSON leak reusable verifier material.
    #[test]
    fn auth_rows_redact_hashes_in_debug_and_omit_them_from_json() {
        let pw_hash = "test-password-digest-secret";
        let token_hash = "test-session-digest-secret";
        let key_hash = "test-api-key-digest-secret";

        let user = PgUserRow {
            id: "usr-01".to_owned(),
            username: "ops01".to_owned(),
            display_name: "Ops".to_owned(),
            role: "operator".to_owned(),
            password_hash: pw_hash.to_owned(),
            disabled: false,
            created_unix: 1_700_000_000,
            updated_unix: 1_700_000_000,
        };
        let session = PgSessionRow {
            token_hash: token_hash.to_owned(),
            user_id: "usr-01".to_owned(),
            created_unix: 1_700_000_000,
            expires_unix: 1_700_003_600,
            revoked: false,
        };
        let api_key = PgApiKeyRow {
            id: "key-01".to_owned(),
            user_id: "usr-01".to_owned(),
            name: "ci-reader".to_owned(),
            role: Some("viewer".to_owned()),
            key_prefix: "demo1".to_owned(),
            key_hash: key_hash.to_owned(),
            scopes: vec!["assets:read".to_owned()],
            created_unix: 1_700_000_000,
            last_used_unix: None,
            expires_unix: None,
            revoked: false,
        };

        let user_debug = format!("{user:?}");
        let session_debug = format!("{session:?}");
        let key_debug = format!("{api_key:?}");
        assert!(!user_debug.contains(pw_hash));
        assert!(user_debug.contains("[redacted]"));
        assert!(!session_debug.contains(token_hash));
        assert!(session_debug.contains("[redacted]"));
        assert!(!key_debug.contains(key_hash));
        assert!(key_debug.contains("[redacted]"));

        let user_json = serde_json::to_string(&user).expect("serialize user");
        let session_json = serde_json::to_string(&session).expect("serialize session");
        let key_json = serde_json::to_string(&api_key).expect("serialize api key");
        assert!(!user_json.contains(pw_hash));
        assert!(!user_json.contains("password_hash"));
        assert!(!session_json.contains(token_hash));
        assert!(!session_json.contains("token_hash"));
        assert!(!key_json.contains(key_hash));
        assert!(!key_json.contains("key_hash"));
    }
}
