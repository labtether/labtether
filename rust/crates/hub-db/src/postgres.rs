//! PostgreSQL persistence backend backed by `sqlx::PgPool` and embedded SQLx migrations.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::types::Json;
use sqlx::{Connection, PgPool, Postgres};

use crate::backup::HubSnapshot;
use crate::pg_backup::{export_all_tables, restore_snapshot_tx};
use crate::store::{HubStore, StoreError, StoreFuture, StoredAlert, StoredAsset, unix_now};

pub(crate) static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Maximum time to wait when acquiring a pooled PostgreSQL connection.
pub const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
/// Per-statement server timeout enforced on every PostgreSQL session (15s).
pub const STATEMENT_TIMEOUT_MS: &str = "15000";
/// Idle-in-transaction server timeout enforced on every PostgreSQL session (30s).
pub const IDLE_IN_TX_TIMEOUT_MS: &str = "30000";
/// Minimum connection idle duration before `before_acquire` runs a live `PING`.
pub const IDLE_PING_THRESHOLD: Duration = Duration::from_secs(2);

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

/// Builds PostgreSQL connection options with bounded statement and idle-in-transaction timeouts.
pub fn parse_connect_options(database_url: &str) -> Result<PgConnectOptions, StoreError> {
    let options = PgConnectOptions::from_str(database_url)?.options([
        ("statement_timeout", STATEMENT_TIMEOUT_MS),
        ("idle_in_transaction_session_timeout", IDLE_IN_TX_TIMEOUT_MS),
    ]);
    Ok(options)
}

/// Builds hardened pool options: 5s acquire timeout, lazy idle ping (>2s), and dead-connection renewal.
pub fn build_pool_options() -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .test_before_acquire(false)
        .before_acquire(|conn, meta| {
            Box::pin(async move {
                if meta.idle_for >= IDLE_PING_THRESHOLD {
                    Ok(conn.ping().await.is_ok())
                } else {
                    Ok(true)
                }
            })
        })
}

/// PostgreSQL implementation of [`HubStore`].
#[derive(Clone)]
pub struct PostgresStore {
    pool: PgPool,
}

impl fmt::Debug for PostgresStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresStore")
            .field("pool_size", &self.pool.size())
            .finish()
    }
}

impl PostgresStore {
    /// Connects to PostgreSQL with hardened pool timeouts and applies all embedded migrations.
    pub async fn connect_and_migrate(database_url: &str) -> Result<Self, StoreError> {
        let connect_options = parse_connect_options(database_url)?;
        let pool = build_pool_options().connect_with(connect_options).await?;
        Self::migrate(&pool).await?;
        Ok(Self { pool })
    }

    /// Whether this version of the Hub has a table called `name`.
    pub fn has_table(name: &str) -> bool {
        let made = format!("CREATE TABLE IF NOT EXISTS {name} (");
        MIGRATOR
            .iter()
            .any(|step| step.sql.as_str().contains(&made))
    }

    /// Runs embedded SQLx migrations idempotently against an existing pool.
    pub async fn migrate(pool: &PgPool) -> Result<(), StoreError> {
        MIGRATOR.run(pool).await?;
        Ok(())
    }

    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Probes idle pool connections and forces renewal if any server-side session died.
    pub async fn renew_dead_connections(&self) -> Result<usize, StoreError> {
        let idle = self.pool.num_idle().max(1);
        let mut healthy = 0usize;
        for _ in 0..idle {
            let mut conn = self.pool.acquire().await?;
            if conn.ping().await.is_ok() {
                healthy += 1;
            } else {
                let _ = conn.detach().close().await;
            }
        }
        Ok(healthy)
    }
}

impl HubStore for PostgresStore {
    fn remove_asset<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            // Its alert, groups and update targets go with it.
            sqlx::query::<Postgres>("DELETE FROM assets WHERE asset_id = $1")
                .bind(asset_id)
                .execute(&self.pool)
                .await?;
            Ok(())
        })
    }

    fn upsert_asset(&self, asset: StoredAsset) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            sqlx::query::<Postgres>(
                "INSERT INTO assets (asset_id, name, status, platform, capabilities, last_seen_unix, \
                     device_type, source, mac_address) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
                 ON CONFLICT (asset_id) DO UPDATE SET \
                     name = COALESCE(assets.kept_name, EXCLUDED.name), \
                     status = EXCLUDED.status, \
                     platform = EXCLUDED.platform, \
                     capabilities = EXCLUDED.capabilities, \
                     last_seen_unix = EXCLUDED.last_seen_unix, \
                     device_type = EXCLUDED.device_type, \
                     source = EXCLUDED.source, \
                     mac_address = COALESCE(EXCLUDED.mac_address, assets.mac_address)",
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
            let row = sqlx::query_as::<Postgres, AssetRow>(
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
            let rows = sqlx::query_as::<Postgres, AssetRow>(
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
            sqlx::query::<Postgres>(
                "INSERT INTO alert_incidents (asset_id, summary, active, acknowledged, updated_unix, \
                     started_unix, acknowledged_unix, resolved_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
                 ON CONFLICT (asset_id) DO UPDATE SET \
                     summary = EXCLUDED.summary, \
                     active = EXCLUDED.active, \
                     acknowledged = EXCLUDED.acknowledged, \
                     updated_unix = EXCLUDED.updated_unix, \
                     started_unix = EXCLUDED.started_unix, \
                     acknowledged_unix = EXCLUDED.acknowledged_unix, \
                     resolved_unix = EXCLUDED.resolved_unix",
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
            let row = sqlx::query_as::<Postgres, AlertRow>(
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
            let rows = sqlx::query_as::<Postgres, AlertRow>(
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
            let row = sqlx::query_as::<Postgres, AlertRow>(
                "WITH updated AS ( \
                     UPDATE alert_incidents ai \
                     SET acknowledged = TRUE, updated_unix = $2, \
                         acknowledged_unix = COALESCE(ai.acknowledged_unix, $2) \
                     FROM assets a \
                     WHERE ai.asset_id = $1 AND a.asset_id = ai.asset_id \
                     RETURNING \
                         ai.asset_id, \
                         a.name AS asset_name, \
                         ai.summary, \
                         ai.active, \
                         ai.acknowledged, \
                         ai.updated_unix, \
                         ai.started_unix, \
                         ai.acknowledged_unix, \
                         ai.resolved_unix \
                 ), audited AS ( \
                     INSERT INTO audit_events (event_type, subject, created_unix) \
                     SELECT 'alert.acknowledged', asset_id, $2 FROM updated \
                 ) \
                 SELECT asset_id, asset_name, summary, active, acknowledged, updated_unix, \
                     started_unix, acknowledged_unix, resolved_unix \
                 FROM updated",
            )
            .bind(asset_id.as_str())
            .bind(now)
            .fetch_optional(&self.pool)
            .await?;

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
            export_all_tables(&self.pool, assets, alerts).await
        })
    }

    fn restore_snapshot(&self, snapshot: HubSnapshot) -> StoreFuture<'_, ()> {
        Box::pin(async move { restore_snapshot_tx(&self.pool, snapshot).await })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ACQUIRE_TIMEOUT, IDLE_IN_TX_TIMEOUT_MS, IDLE_PING_THRESHOLD, STATEMENT_TIMEOUT_MS,
        build_pool_options, parse_connect_options,
    };

    /// Risk: missing PostgreSQL pool timeouts allow slow queries or dead idle connections to
    /// stall Hub handlers indefinitely.
    #[test]
    fn configures_hardened_pool_and_session_timeouts() {
        assert_eq!(ACQUIRE_TIMEOUT.as_secs(), 5);
        assert_eq!(STATEMENT_TIMEOUT_MS, "15000");
        assert_eq!(IDLE_IN_TX_TIMEOUT_MS, "30000");
        assert_eq!(IDLE_PING_THRESHOLD.as_secs(), 2);

        let opts =
            parse_connect_options("postgres://demo:pw@192.0.2.10:5432/labtether").expect("parse");
        let debug = format!("{opts:?}");
        assert!(debug.contains("statement_timeout"));
        assert!(debug.contains("idle_in_transaction_session_timeout"));

        let pool_opts = build_pool_options();
        assert_eq!(pool_opts.get_acquire_timeout(), ACQUIRE_TIMEOUT);
        assert!(!pool_opts.get_test_before_acquire());
    }
}
