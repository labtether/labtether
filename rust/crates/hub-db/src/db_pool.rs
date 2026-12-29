//! Dual-backend database pool, URL resolution, hold, and single-instance lock.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use sqlx::{PgPool, SqlitePool};

use crate::pg_hold::PgHold;
use crate::pg_instance_lock::{InstanceLockError, PgInstanceLock};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::sqlite_lock::{SqliteHold, SqliteInstanceLock};
use crate::store::{HubStore, StoreError};

/// Default SQLite filename inside `LABTETHER_DATA_DIR` when `DATABASE_URL` is unset.
pub const DEFAULT_SQLITE_FILENAME: &str = "hub.db";

/// Database target resolved from `DATABASE_URL` and `LABTETHER_DATA_DIR`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseTarget {
    Sqlite(String),
    Postgres(String),
    Memory,
}

impl DatabaseTarget {
    /// Human-readable backend name for startup logs (never prints credentials or paths).
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Sqlite(_) => "sqlite",
            Self::Postgres(_) => "postgres",
            Self::Memory => "memory",
        }
    }

    pub fn url(&self) -> Option<&str> {
        match self {
            Self::Sqlite(url) | Self::Postgres(url) => Some(url.as_str()),
            Self::Memory => None,
        }
    }
}

/// Builds the default `sqlite://<data_dir>/hub.db` URL.
pub fn default_sqlite_url(data_dir: &Path) -> String {
    let path = data_dir.join(DEFAULT_SQLITE_FILENAME);
    format!("sqlite://{}", path.display())
}

/// Resolves `DATABASE_URL` (when set) or defaults to embedded SQLite in `data_dir`.
pub fn resolve_database_target(
    database_url: Option<&str>,
    data_dir: &Path,
) -> Result<DatabaseTarget, StoreError> {
    let raw = database_url.map(str::trim).filter(|url| !url.is_empty());
    let Some(url) = raw else {
        return Ok(DatabaseTarget::Sqlite(default_sqlite_url(data_dir)));
    };
    let lower = url.to_ascii_lowercase();
    if lower == "memory://" || lower == "memory" {
        Ok(DatabaseTarget::Memory)
    } else if lower.starts_with("sqlite:") {
        Ok(DatabaseTarget::Sqlite(url.to_owned()))
    } else if lower.starts_with("postgres://") || lower.starts_with("postgresql://") {
        Ok(DatabaseTarget::Postgres(url.to_owned()))
    } else {
        Err(StoreError::InvalidConfig(
            "DATABASE_URL must start with sqlite://, postgres://, postgresql://, or memory://"
                .to_owned(),
        ))
    }
}

/// Returns whether a URL points at SQLite.
pub fn is_sqlite_url(url: &str) -> bool {
    url.trim().to_ascii_lowercase().starts_with("sqlite:")
}

/// Unified database connection pool for PostgreSQL 19 or embedded SQLite (WAL).
#[derive(Clone)]
pub enum DbPool {
    Postgres(PgPool),
    Sqlite(SqlitePool),
}

impl fmt::Debug for DbPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Postgres(pool) => f
                .debug_struct("DbPool::Postgres")
                .field("size", &pool.size())
                .finish(),
            Self::Sqlite(pool) => f
                .debug_struct("DbPool::Sqlite")
                .field("size", &pool.size())
                .finish(),
        }
    }
}

impl DbPool {
    pub fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres(_))
    }

    pub fn is_sqlite(&self) -> bool {
        matches!(self, Self::Sqlite(_))
    }

    pub fn as_postgres(&self) -> Option<&PgPool> {
        match self {
            Self::Postgres(pool) => Some(pool),
            Self::Sqlite(_) => None,
        }
    }

    pub fn as_sqlite(&self) -> Option<&SqlitePool> {
        match self {
            Self::Sqlite(pool) => Some(pool),
            Self::Postgres(_) => None,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Postgres(_) => "postgres",
            Self::Sqlite(_) => "sqlite",
        }
    }

    pub async fn close(&self) {
        match self {
            Self::Postgres(pool) => pool.close().await,
            Self::Sqlite(pool) => pool.close().await,
        }
    }
}

impl From<PgPool> for DbPool {
    fn from(pool: PgPool) -> Self {
        Self::Postgres(pool)
    }
}

impl From<SqlitePool> for DbPool {
    fn from(pool: SqlitePool) -> Self {
        Self::Sqlite(pool)
    }
}

/// Connected persistent store pairing [`HubStore`] with its underlying [`DbPool`].
#[derive(Clone, Debug)]
pub enum PersistentStore {
    Postgres(PostgresStore),
    Sqlite(SqliteStore),
}

impl PersistentStore {
    /// Connects to SQLite or PostgreSQL based on `database_url` and runs migrations.
    pub async fn connect_and_migrate(database_url: &str) -> Result<Self, StoreError> {
        if is_sqlite_url(database_url) {
            Ok(Self::Sqlite(
                SqliteStore::connect_and_migrate(database_url).await?,
            ))
        } else {
            Ok(Self::Postgres(
                PostgresStore::connect_and_migrate(database_url).await?,
            ))
        }
    }

    pub fn db_pool(&self) -> DbPool {
        match self {
            Self::Postgres(store) => DbPool::Postgres(store.pool().clone()),
            Self::Sqlite(store) => DbPool::Sqlite(store.pool().clone()),
        }
    }

    pub fn into_hub_store(self) -> Arc<dyn HubStore> {
        match self {
            Self::Postgres(store) => Arc::new(store),
            Self::Sqlite(store) => Arc::new(store),
        }
    }

    pub fn hub_store(&self) -> Arc<dyn HubStore> {
        match self {
            Self::Postgres(store) => Arc::new(store.clone()),
            Self::Sqlite(store) => Arc::new(store.clone()),
        }
    }
}

/// Exclusive pool hold for safe hot backup restore on either PostgreSQL or SQLite.
pub enum DbHold {
    Postgres(PgHold),
    Sqlite(SqliteHold),
}

impl DbHold {
    pub async fn take(pool: &DbPool) -> Result<Self, StoreError> {
        match pool {
            DbPool::Postgres(pg) => Ok(Self::Postgres(PgHold::take(pg).await?)),
            DbPool::Sqlite(sq) => Ok(Self::Sqlite(SqliteHold::take(sq).await?)),
        }
    }

    pub async fn connect(&self) -> Result<PersistentStore, StoreError> {
        match self {
            Self::Postgres(hold) => Ok(PersistentStore::Postgres(hold.connect().await?)),
            Self::Sqlite(hold) => Ok(PersistentStore::Sqlite(hold.connect().await?)),
        }
    }

    pub async fn close(self) {
        match self {
            Self::Postgres(hold) => hold.close().await,
            Self::Sqlite(hold) => hold.close().await,
        }
    }
}

/// Single-instance lock preventing two Hub processes from sharing one database.
#[derive(Debug)]
pub enum InstanceLock {
    Postgres(PgInstanceLock),
    Sqlite(SqliteInstanceLock),
}

impl InstanceLock {
    pub async fn try_acquire(database_url: &str) -> Result<Self, InstanceLockError> {
        if is_sqlite_url(database_url) {
            Ok(Self::Sqlite(SqliteInstanceLock::try_acquire(database_url)?))
        } else {
            Ok(Self::Postgres(
                PgInstanceLock::try_acquire(database_url).await?,
            ))
        }
    }

    pub async fn release(self) {
        match self {
            Self::Postgres(lock) => lock.release().await,
            Self::Sqlite(lock) => lock.release(),
        }
    }
}

impl From<PgInstanceLock> for InstanceLock {
    fn from(lock: PgInstanceLock) -> Self {
        Self::Postgres(lock)
    }
}

impl From<SqliteInstanceLock> for InstanceLock {
    fn from(lock: SqliteInstanceLock) -> Self {
        Self::Sqlite(lock)
    }
}

/// Dispatches an identical SQLx query expression across PostgreSQL and SQLite pools.
#[macro_export]
macro_rules! dispatch_pool {
    ($pool:expr, |$p:ident| $body:expr) => {
        match $pool {
            $crate::DbPool::Postgres($p) => $body,
            $crate::DbPool::Sqlite($p) => $body,
        }
    };
}

/// Begins a transaction on PostgreSQL (`BEGIN`) or SQLite (`BEGIN IMMEDIATE`) and runs `$body`.
#[macro_export]
macro_rules! dispatch_tx {
    ($pool:expr, |$tx:ident| $body:expr) => {
        match $pool {
            $crate::DbPool::Postgres(pool) => {
                let mut $tx = pool.begin().await?;
                $body
            }
            $crate::DbPool::Sqlite(pool) => {
                let mut $tx = pool.begin_with("BEGIN IMMEDIATE").await?;
                $body
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{DatabaseTarget, resolve_database_target};

    /// Risk: unset `DATABASE_URL` falls back to MemoryStore or rejects valid sqlite/postgres URLs.
    #[test]
    fn resolves_sqlite_default_and_explicit_backends() {
        let dir = Path::new("/var/lib/labtether");
        assert_eq!(
            resolve_database_target(None, dir).unwrap(),
            DatabaseTarget::Sqlite("sqlite:///var/lib/labtether/hub.db".to_owned())
        );
        assert_eq!(
            resolve_database_target(Some("   "), dir).unwrap(),
            DatabaseTarget::Sqlite("sqlite:///var/lib/labtether/hub.db".to_owned())
        );
        assert_eq!(
            resolve_database_target(Some("sqlite::memory:"), dir).unwrap(),
            DatabaseTarget::Sqlite("sqlite::memory:".to_owned())
        );
        assert_eq!(
            resolve_database_target(Some("postgres://demo:pw@192.0.2.10/labtether"), dir).unwrap(),
            DatabaseTarget::Postgres("postgres://demo:pw@192.0.2.10/labtether".to_owned())
        );
        assert_eq!(
            resolve_database_target(Some("memory://"), dir).unwrap(),
            DatabaseTarget::Memory
        );
        assert!(resolve_database_target(Some("mysql://demo/db"), dir).is_err());
    }
}
