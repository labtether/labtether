//! Recordings of sessions in PostgreSQL. What they hold is encrypted before it comes here.

use std::fmt;

use sqlx::{PgPool, Postgres};

use crate::store::StoreError;

/// A recording without what it holds.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgRecording {
    pub id: String,
    pub kind: String,
    pub asset_id: String,
    pub asset_name: String,
    pub actor: String,
    pub started_unix: i64,
    pub duration_ms: i64,
    pub bytes: i64,
    pub parts: i32,
    /// Empty while the session goes on.
    pub end_reason: String,
}

const COLUMNS: &str =
    "id, kind, asset_id, asset_name, actor, started_unix, duration_ms, bytes, parts, end_reason";

#[derive(Clone)]
pub struct PgRecordings {
    pool: PgPool,
}

impl fmt::Debug for PgRecordings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PgRecordings")
    }
}

impl PgRecordings {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert(&self, new: &PgRecording) -> Result<(), StoreError> {
        sqlx::query::<Postgres>(
            "INSERT INTO session_recordings (id, kind, asset_id, asset_name, actor, started_unix) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&new.id)
        .bind(&new.kind)
        .bind(&new.asset_id)
        .bind(&new.asset_name)
        .bind(&new.actor)
        .bind(new.started_unix)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn add_part(
        &self,
        id: &str,
        part: i32,
        sealed: &[u8],
        duration_ms: i64,
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query::<Postgres>(
            "INSERT INTO session_recording_parts (recording_id, part, sealed) VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(part)
        .bind(sealed)
        .execute(&mut *transaction)
        .await?;
        sqlx::query::<Postgres>(
            "UPDATE session_recordings \
             SET parts = $2 + 1, bytes = bytes + $3, duration_ms = $4 WHERE id = $1",
        )
        .bind(id)
        .bind(part)
        .bind(sealed.len() as i64)
        .bind(duration_ms)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Closes a recording. One without anything in it goes away.
    pub async fn end(&self, id: &str, reason: &str, duration_ms: i64) -> Result<(), StoreError> {
        sqlx::query::<Postgres>(
            "UPDATE session_recordings \
             SET end_reason = $2, duration_ms = GREATEST(duration_ms, $3) WHERE id = $1",
        )
        .bind(id)
        .bind(reason)
        .bind(duration_ms)
        .execute(&self.pool)
        .await?;
        self.delete_empty().await
    }

    /// Closes the recordings that a stopped Hub left open.
    pub async fn end_all(&self, reason: &str) -> Result<(), StoreError> {
        sqlx::query::<Postgres>(
            "UPDATE session_recordings SET end_reason = $1 WHERE end_reason = ''",
        )
        .bind(reason)
        .execute(&self.pool)
        .await?;
        self.delete_empty().await
    }

    async fn delete_empty(&self) -> Result<(), StoreError> {
        sqlx::query::<Postgres>(
            "DELETE FROM session_recordings WHERE end_reason <> '' AND parts = 0",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The newest first.
    pub async fn list(&self, limit: i64) -> Result<Vec<PgRecording>, StoreError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM session_recordings ORDER BY started_unix DESC, id DESC LIMIT $1"
        );
        let rows = sqlx::query_as::<Postgres, PgRecording>(sqlx::AssertSqlSafe(sql))
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    pub async fn get(&self, id: &str) -> Result<Option<PgRecording>, StoreError> {
        let sql = format!("SELECT {COLUMNS} FROM session_recordings WHERE id = $1");
        let row = sqlx::query_as::<Postgres, PgRecording>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    pub async fn part(&self, id: &str, part: i32) -> Result<Option<Vec<u8>>, StoreError> {
        let sealed = sqlx::query_scalar::<Postgres, Vec<u8>>(
            "SELECT sealed FROM session_recording_parts WHERE recording_id = $1 AND part = $2",
        )
        .bind(id)
        .bind(part)
        .fetch_optional(&self.pool)
        .await?;
        Ok(sealed)
    }

    /// Deletes a recording that has ended. `false` when there was none.
    pub async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        let deleted = sqlx::query::<Postgres>(
            "DELETE FROM session_recordings WHERE id = $1 AND end_reason <> ''",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(deleted.rows_affected() > 0)
    }

    /// What all recordings take.
    pub async fn total_bytes(&self) -> Result<i64, StoreError> {
        let total = sqlx::query_scalar::<Postgres, i64>(
            "SELECT COALESCE(SUM(bytes), 0)::BIGINT FROM session_recordings",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(total)
    }

    /// The oldest recording that has ended, if it began before `before_unix`.
    pub async fn oldest(&self, before_unix: i64) -> Result<Option<PgRecording>, StoreError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM session_recordings \
             WHERE end_reason <> '' AND started_unix < $1 ORDER BY started_unix, id LIMIT 1"
        );
        let row = sqlx::query_as::<Postgres, PgRecording>(sqlx::AssertSqlSafe(sql))
            .bind(before_unix)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }
}
