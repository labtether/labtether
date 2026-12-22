//! Keeps everybody else away from the database while a backup is restored.

use sqlx::pool::PoolConnection;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres};

use crate::postgres::{ACQUIRE_TIMEOUT, PostgresStore};
use crate::store::StoreError;

/// Every connection of a pool. Whoever needs one waits until this is dropped, or gets an
/// error once it is closed.
pub struct PgHold {
    pool: PgPool,
    held: Vec<PoolConnection<Postgres>>,
}

impl PgHold {
    /// Waits for the statements that are running. Fails when one of them takes longer than
    /// [`ACQUIRE_TIMEOUT`], and then everything goes on as before.
    pub async fn take(pool: &PgPool) -> Result<Self, StoreError> {
        let mut held = Vec::new();
        for _ in 0..pool.options().get_max_connections() {
            held.push(pool.acquire().await?);
        }
        let pool = pool.clone();
        Ok(Self { pool, held })
    }

    /// Opens the one connection that can write now.
    pub async fn connect(&self) -> Result<PostgresStore, StoreError> {
        let options = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(ACQUIRE_TIMEOUT);
        let options = options.connect_with((*self.pool.connect_options()).clone());
        Ok(PostgresStore::from_pool(options.await?))
    }

    /// Closes the pool for good. Nobody gets a connection in between.
    pub async fn close(self) {
        let closed = self.pool.close();
        drop(self.held);
        closed.await;
    }
}
