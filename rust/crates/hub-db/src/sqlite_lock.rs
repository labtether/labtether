//! Exclusive SQLite pool hold for hot restore and OS file-based single-instance lock.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::path::PathBuf;

use sqlx::pool::PoolConnection;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Sqlite, SqlitePool};

use crate::pg_instance_lock::InstanceLockError;
use crate::postgres::ACQUIRE_TIMEOUT;
use crate::sqlite::{SqliteStore, ensure_parent_dir, sqlite_file_path, tighten_file_permissions};
use crate::store::StoreError;

/// Exclusive pool hold for hot backup restore on SQLite.
pub struct SqliteHold {
    pool: SqlitePool,
    held: Vec<PoolConnection<Sqlite>>,
}

impl SqliteHold {
    pub async fn take(pool: &SqlitePool) -> Result<Self, StoreError> {
        let mut held = Vec::new();
        for _ in 0..pool.options().get_max_connections() {
            held.push(pool.acquire().await?);
        }
        Ok(Self {
            pool: pool.clone(),
            held,
        })
    }

    pub async fn connect(&self) -> Result<SqliteStore, StoreError> {
        let options = SqlitePoolOptions::new()
            .max_connections(1)
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect_with((*self.pool.connect_options()).clone())
            .await?;
        Ok(SqliteStore::from_pool(options))
    }

    pub async fn close(self) {
        let closed = self.pool.close();
        drop(self.held);
        closed.await;
    }
}

/// Cross-platform OS file lock preventing two Hub processes from opening the same SQLite DB.
pub struct SqliteInstanceLock {
    file: Option<File>,
}

impl fmt::Debug for SqliteInstanceLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteInstanceLock")
            .field("held", &self.file.is_some())
            .finish()
    }
}

impl SqliteInstanceLock {
    pub fn try_acquire(database_url: &str) -> Result<Self, InstanceLockError> {
        let Some(db_path) = sqlite_file_path(database_url) else {
            return Ok(Self { file: None });
        };
        ensure_parent_dir(&db_path)?;
        let mut lock_os = db_path.into_os_string();
        lock_os.push(".lock");
        let lock_path = PathBuf::from(lock_os);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|err| {
                StoreError::InvalidConfig(format!("cannot open {}: {err}", lock_path.display()))
            })?;
        tighten_file_permissions(&lock_path);
        match file.try_lock() {
            Ok(()) => Ok(Self { file: Some(file) }),
            Err(std::fs::TryLockError::WouldBlock) => Err(InstanceLockError::Busy),
            Err(std::fs::TryLockError::Error(err)) => Err(StoreError::InvalidConfig(format!(
                "cannot lock {}: {err}",
                lock_path.display()
            ))
            .into()),
        }
    }

    pub fn release(mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SqliteInstanceLock;
    use crate::pg_instance_lock::InstanceLockError;

    /// Risk: two Hub processes open the same SQLite file simultaneously and corrupt state.
    #[test]
    fn sqlite_instance_lock_blocks_second_holder_until_released() {
        let dir = std::env::temp_dir().join(format!("lt-sq-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let url = format!("sqlite://{}/hub.db", dir.display());
        let first = SqliteInstanceLock::try_acquire(&url).expect("first lock");
        assert!(matches!(
            SqliteInstanceLock::try_acquire(&url),
            Err(InstanceLockError::Busy)
        ));
        first.release();
        let second = SqliteInstanceLock::try_acquire(&url).expect("reacquire after release");
        second.release();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
