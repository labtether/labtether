//! Embedded SQLite (WAL mode) persistence backend for zero-setup LabTether Hubs.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::types::Json;
use sqlx::{Sqlite, SqlitePool};

use crate::backup::HubSnapshot;
use crate::postgres::ACQUIRE_TIMEOUT;
use crate::sqlite_backup::{export_all_tables_sqlite, restore_snapshot_tx_sqlite};
use crate::store::{HubStore, StoreError, StoreFuture, StoredAlert, StoredAsset, unix_now};

pub(crate) static SQLITE_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations_sqlite");

const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const SQLITE_MAX_CONNECTIONS: u32 = 4;

#[derive(sqlx::FromRow)]
struct AssetRow {
    asset_id: String,
    name: String,
    status: String,
    platform: String,
    capabilities: Json<Vec<String>>,
    last_seen_unix: i64,
    device_type: Option<String>,
    source: Option<String>,
    mac_address: Option<String>,
}

impl From<AssetRow> for StoredAsset {
    fn from(row: AssetRow) -> Self {
        Self {
            asset_id: row.asset_id,
            name: row.name,
            status: row.status,
            platform: row.platform,
            capabilities: row.capabilities.0,
            last_seen_unix: row.last_seen_unix,
            device_type: row.device_type,
            source: row.source,
            mac_address: row.mac_address,
        }
    }
}

#[derive(sqlx::FromRow)]
struct AlertRow {
    asset_id: String,
    asset_name: String,
    summary: String,
    active: bool,
    acknowledged: bool,
    updated_unix: i64,
    started_unix: Option<i64>,
    acknowledged_unix: Option<i64>,
    resolved_unix: Option<i64>,
}

impl From<AlertRow> for StoredAlert {
    fn from(row: AlertRow) -> Self {
        Self {
            asset_id: row.asset_id,
            asset_name: row.asset_name,
            summary: row.summary,
            active: row.active,
            acknowledged: row.acknowledged,
            updated_unix: row.updated_unix,
            started_unix: row.started_unix,
            acknowledged_unix: row.acknowledged_unix,
            resolved_unix: row.resolved_unix,
        }
    }
}

/// Extracts the filesystem path from a SQLite URL, or `None` for `:memory:` databases.
pub fn sqlite_file_path(database_url: &str) -> Option<PathBuf> {
    let stripped = database_url
        .trim()
        .strip_prefix("sqlite://")
        .or_else(|| database_url.trim().strip_prefix("sqlite:"))?;
    let (path_part, query_part) = stripped.split_once('?').unwrap_or((stripped, ""));
    if path_part.is_empty()
        || path_part == ":memory:"
        || query_part
            .split('&')
            .any(|pair| pair.eq_ignore_ascii_case("mode=memory"))
    {
        return None;
    }
    Some(PathBuf::from(path_part))
}

/// Builds WAL-tuned SQLite connection options with foreign keys and bounded busy timeout.
pub fn parse_sqlite_connect_options(
    database_url: &str,
) -> Result<SqliteConnectOptions, StoreError> {
    let options = SqliteConnectOptions::from_str(database_url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(SQLITE_BUSY_TIMEOUT)
        .pragma("temp_store", "MEMORY")
        .pragma("cache_size", "-16000")
        .optimize_on_close(true, Some(400));
    Ok(options)
}

pub(crate) fn ensure_parent_dir(path: &Path) -> Result<(), StoreError> {
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(());
    };
    fs::create_dir_all(parent).map_err(|err| {
        StoreError::InvalidConfig(format!("cannot create {}: {err}", parent.display()))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub(crate) fn tighten_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Embedded SQLite (WAL) implementation of [`HubStore`].
#[derive(Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
}

impl fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteStore")
            .field("pool_size", &self.pool.size())
            .finish()
    }
}

impl SqliteStore {
    /// Connects to SQLite in WAL mode, tightens file permissions, and runs embedded migrations.
    pub async fn connect_and_migrate(database_url: &str) -> Result<Self, StoreError> {
        let file_path = sqlite_file_path(database_url);
        if let Some(path) = &file_path {
            ensure_parent_dir(path)?;
        }
        let connect_options = parse_sqlite_connect_options(database_url)?;
        let max_conns = if file_path.is_some() {
            SQLITE_MAX_CONNECTIONS
        } else {
            1
        };
        let pool = SqlitePoolOptions::new()
            .max_connections(max_conns)
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect_with(connect_options)
            .await?;
        if let Some(path) = &file_path {
            tighten_file_permissions(path);
        }
        Self::migrate(&pool).await?;
        Ok(Self { pool })
    }

    /// Creates a migrated in-memory SQLite store for fast self-contained tests.
    pub async fn in_memory() -> Result<Self, StoreError> {
        Self::connect_and_migrate("sqlite::memory:").await
    }

    /// Runs embedded SQLite migrations idempotently against an existing pool.
    pub async fn migrate(pool: &SqlitePool) -> Result<(), StoreError> {
        SQLITE_MIGRATOR.run(pool).await?;
        Ok(())
    }

    pub fn from_pool(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}

impl HubStore for SqliteStore {
    fn remove_asset<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            sqlx::query::<Sqlite>("DELETE FROM assets WHERE asset_id = $1")
                .bind(asset_id)
                .execute(&self.pool)
                .await?;
            Ok(())
        })
    }

    fn upsert_asset(&self, asset: StoredAsset) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            sqlx::query::<Sqlite>(
                "INSERT INTO assets (asset_id, name, status, platform, capabilities, last_seen_unix, \
                     device_type, source, mac_address) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
                 ON CONFLICT (asset_id) DO UPDATE SET \
                     name = COALESCE(assets.kept_name, excluded.name), \
                     status = excluded.status, \
                     platform = excluded.platform, \
                     capabilities = excluded.capabilities, \
                     last_seen_unix = excluded.last_seen_unix, \
                     device_type = excluded.device_type, \
                     source = excluded.source, \
                     mac_address = COALESCE(excluded.mac_address, assets.mac_address)",
            )
            .bind(asset.asset_id)
            .bind(asset.name)
            .bind(asset.status)
            .bind(asset.platform)
            .bind(Json(asset.capabilities))
            .bind(asset.last_seen_unix)
            .bind(asset.device_type)
            .bind(asset.source)
            .bind(asset.mac_address)
            .execute(&self.pool)
            .await?;
            Ok(())
        })
    }

    fn get_asset<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, Option<StoredAsset>> {
        let asset_id = asset_id.to_owned();
        Box::pin(async move {
            let row = sqlx::query_as::<Sqlite, AssetRow>(
                "SELECT asset_id, name, status, platform, capabilities, last_seen_unix, \
                     device_type, source, mac_address \
                 FROM assets \
                 WHERE asset_id = $1",
            )
            .bind(asset_id.as_str())
            .fetch_optional(&self.pool)
            .await?;
            Ok(row.map(StoredAsset::from))
        })
    }

    fn list_assets(&self) -> StoreFuture<'_, Vec<StoredAsset>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<Sqlite, AssetRow>(
                "SELECT asset_id, name, status, platform, capabilities, last_seen_unix, \
                     device_type, source, mac_address \
                 FROM assets \
                 ORDER BY asset_id ASC",
            )
            .fetch_all(&self.pool)
            .await?;
            Ok(rows.into_iter().map(StoredAsset::from).collect())
        })
    }

    fn upsert_alert(&self, alert: StoredAlert) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            sqlx::query::<Sqlite>(
                "INSERT INTO alert_incidents (asset_id, summary, active, acknowledged, updated_unix, \
                     started_unix, acknowledged_unix, resolved_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
                 ON CONFLICT (asset_id) DO UPDATE SET \
                     summary = excluded.summary, \
                     active = excluded.active, \
                     acknowledged = excluded.acknowledged, \
                     updated_unix = excluded.updated_unix, \
                     started_unix = excluded.started_unix, \
                     acknowledged_unix = excluded.acknowledged_unix, \
                     resolved_unix = excluded.resolved_unix",
            )
            .bind(alert.asset_id)
            .bind(alert.summary)
            .bind(alert.active)
            .bind(alert.acknowledged)
            .bind(alert.updated_unix)
            .bind(alert.started_unix)
            .bind(alert.acknowledged_unix)
            .bind(alert.resolved_unix)
            .execute(&self.pool)
            .await?;
            Ok(())
        })
    }

    fn get_alert<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, Option<StoredAlert>> {
        let asset_id = asset_id.to_owned();
        Box::pin(async move {
            let row = sqlx::query_as::<Sqlite, AlertRow>(
                "SELECT \
                     ai.asset_id, \
                     a.name AS asset_name, \
                     ai.summary, \
                     ai.active, \
                     ai.acknowledged, \
                     ai.updated_unix, \
                     ai.started_unix, \
                     ai.acknowledged_unix, \
                     ai.resolved_unix \
                 FROM alert_incidents ai \
                 INNER JOIN assets a ON a.asset_id = ai.asset_id \
                 WHERE ai.asset_id = $1",
            )
            .bind(asset_id.as_str())
            .fetch_optional(&self.pool)
            .await?;
            Ok(row.map(StoredAlert::from))
        })
    }

    fn list_alerts(&self) -> StoreFuture<'_, Vec<StoredAlert>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<Sqlite, AlertRow>(
                "SELECT \
                     ai.asset_id, \
                     a.name AS asset_name, \
                     ai.summary, \
                     ai.active, \
                     ai.acknowledged, \
                     ai.updated_unix, \
                     ai.started_unix, \
                     ai.acknowledged_unix, \
                     ai.resolved_unix \
                 FROM alert_incidents ai \
                 INNER JOIN assets a ON a.asset_id = ai.asset_id \
                 ORDER BY ai.asset_id ASC",
            )
            .fetch_all(&self.pool)
            .await?;
            Ok(rows.into_iter().map(StoredAlert::from).collect())
        })
    }

    fn acknowledge_alert<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, StoredAlert> {
        let asset_id = asset_id.to_owned();
        Box::pin(async move {
            let now = unix_now();
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            let changed = sqlx::query::<Sqlite>(
                "UPDATE alert_incidents \
                 SET acknowledged = TRUE, updated_unix = $2, \
                     acknowledged_unix = COALESCE(acknowledged_unix, $2) \
                 WHERE asset_id = $1",
            )
            .bind(asset_id.as_str())
            .bind(now)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if changed == 0 {
                return Err(StoreError::NotFound(asset_id));
            }
            sqlx::query::<Sqlite>(
                "INSERT INTO audit_events (event_type, subject, created_unix) \
                 VALUES ('alert.acknowledged', $1, $2)",
            )
            .bind(asset_id.as_str())
            .bind(now)
            .execute(&mut *tx)
            .await?;
            let row = sqlx::query_as::<Sqlite, AlertRow>(
                "SELECT \
                     ai.asset_id, \
                     a.name AS asset_name, \
                     ai.summary, \
                     ai.active, \
                     ai.acknowledged, \
                     ai.updated_unix, \
                     ai.started_unix, \
                     ai.acknowledged_unix, \
                     ai.resolved_unix \
                 FROM alert_incidents ai \
                 INNER JOIN assets a ON a.asset_id = ai.asset_id \
                 WHERE ai.asset_id = $1",
            )
            .bind(asset_id.as_str())
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            let Some(row) = row else {
                return Err(StoreError::NotFound(asset_id));
            };
            Ok(StoredAlert::from(row))
        })
    }

    fn export_snapshot(&self) -> StoreFuture<'_, HubSnapshot> {
        Box::pin(async move {
            let assets = self.list_assets().await?;
            let alerts = self.list_alerts().await?;
            export_all_tables_sqlite(&self.pool, assets, alerts).await
        })
    }

    fn restore_snapshot(&self, snapshot: HubSnapshot) -> StoreFuture<'_, ()> {
        Box::pin(async move { restore_snapshot_tx_sqlite(&self.pool, snapshot).await })
    }
}

#[cfg(test)]
mod tests {
    use super::SqliteStore;
    use crate::store::{HubStore, StoredAlert, StoredAsset};

    /// Risk: SQLite migrations fail to apply, WAL CRUD drifts from HubStore contract, or
    /// JSON backup export/restore loses rows or types.
    #[tokio::test]
    async fn sqlite_migrates_and_round_trips_core_and_snapshot() {
        let store = SqliteStore::in_memory().await.expect("in-memory sqlite");
        let asset = StoredAsset {
            asset_id: "node-1".to_owned(),
            name: "nas01".to_owned(),
            status: "online".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["metrics".to_owned(), "terminal".to_owned()],
            last_seen_unix: 1_700_000_000,
            device_type: Some("host".to_owned()),
            source: Some("agent".to_owned()),
            mac_address: Some("02:00:5e:00:53:01".to_owned()),
        };
        store.upsert_asset(asset.clone()).await.unwrap();
        // A write without a MAC address keeps the known one, which is needed to wake the device.
        let without_mac = StoredAsset {
            mac_address: None,
            ..asset.clone()
        };
        store.upsert_asset(without_mac).await.unwrap();
        assert_eq!(store.get_asset("node-1").await.unwrap(), Some(asset));

        let alert = StoredAlert {
            asset_id: "node-1".to_owned(),
            asset_name: "nas01".to_owned(),
            summary: "Disk full".to_owned(),
            active: true,
            acknowledged: false,
            updated_unix: 1_700_000_010,
            started_unix: Some(1_700_000_010),
            acknowledged_unix: None,
            resolved_unix: None,
        };
        store.upsert_alert(alert).await.unwrap();
        let acked = store.acknowledge_alert("node-1").await.unwrap();
        assert!(acked.acknowledged);
        assert!(acked.acknowledged_unix.is_some());

        let snapshot = store.export_snapshot().await.unwrap();
        assert_eq!(
            snapshot.tables.len(),
            crate::backup::ALL_BACKUP_TABLES.len()
        );
        let target = SqliteStore::in_memory().await.unwrap();
        target.restore_snapshot(snapshot).await.unwrap();
        assert_eq!(
            target.list_assets().await.unwrap(),
            store.list_assets().await.unwrap()
        );
        assert!(
            target
                .get_alert("node-1")
                .await
                .unwrap()
                .unwrap()
                .acknowledged
        );
    }
}
