//! Single-instance PostgreSQL advisory lock held by a running Hub.
//!
//! Uses a dedicated session connection outside the query [`sqlx::PgPool`] so pool
//! draining during backup restore ([`crate::PgHold`]) never deadlocks on the lock
//! connection.

use std::fmt;

use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, PgConnection, Postgres};
use thiserror::Error;

use crate::postgres::{ACQUIRE_TIMEOUT, parse_connect_options};
use crate::store::StoreError;

/// Fixed PostgreSQL advisory lock key (`"LTHUB_LK"` in ASCII).
pub const HUB_INSTANCE_LOCK_KEY: i64 = 0x4C54_4855_425F_4C4B;

#[derive(Debug, Error)]
pub enum InstanceLockError {
    #[error(
        "Another LabTether Hub is already using this database. Stop it before starting another one."
    )]
    Busy,
    #[error("database lock check failed: {0}")]
    Database(#[from] StoreError),
}

/// Dedicated PostgreSQL session holding [`HUB_INSTANCE_LOCK_KEY`].
///
/// Releasing it with [`Self::release`] unlocks and closes the session immediately.
/// Dropping it closes the TCP connection so PostgreSQL releases the session lock.
pub struct PgInstanceLock {
    conn: Option<PgConnection>,
}

impl fmt::Debug for PgInstanceLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgInstanceLock")
            .field("held", &self.conn.is_some())
            .finish()
    }
}

impl PgInstanceLock {
    /// Connects a dedicated session and takes [`HUB_INSTANCE_LOCK_KEY`] without waiting.
    pub async fn try_acquire(database_url: &str) -> Result<Self, InstanceLockError> {
        let options = parse_connect_options(database_url)?;
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect_with(options)
            .await
            .map_err(StoreError::Database)?;
        let mut conn = pool.acquire().await.map_err(StoreError::Database)?.detach();
        pool.close().await;

        let acquired = sqlx::query_scalar::<Postgres, bool>("SELECT pg_try_advisory_lock($1)")
            .bind(HUB_INSTANCE_LOCK_KEY)
            .fetch_one(&mut conn)
            .await
            .map_err(StoreError::Database)?;

        if !acquired {
            let _ = conn.close().await;
            return Err(InstanceLockError::Busy);
        }

        Ok(Self { conn: Some(conn) })
    }

    /// Unlocks [`HUB_INSTANCE_LOCK_KEY`] and closes the dedicated session cleanly.
    pub async fn release(mut self) {
        let Some(mut conn) = self.conn.take() else {
            return;
        };
        let _ = sqlx::query::<Postgres>("SELECT pg_advisory_unlock($1)")
            .bind(HUB_INSTANCE_LOCK_KEY)
            .execute(&mut conn)
            .await;
        let _ = conn.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::{HUB_INSTANCE_LOCK_KEY, InstanceLockError};

    /// Risk: changing the lock key breaks coordination across Hub versions, or the busy
    /// error message fails to explain why startup stopped.
    #[test]
    fn instance_lock_key_is_fixed_and_error_is_plain_language() {
        assert_eq!(HUB_INSTANCE_LOCK_KEY, 0x4C54_4855_425F_4C4B);
        let msg = InstanceLockError::Busy.to_string();
        assert!(msg.contains("already using this database"), "{msg}");
    }
}
