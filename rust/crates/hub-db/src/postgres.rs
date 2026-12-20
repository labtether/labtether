//! PostgreSQL persistence backend backed by `sqlx::PgPool` and embedded SQLx migrations.

use std::fmt;

use sqlx::postgres::PgPoolOptions;
use sqlx::types::Json;
use sqlx::{PgPool, Postgres};

use crate::backup::HubSnapshot;
use crate::store::{HubStore, StoreError, StoreFuture, StoredAlert, StoredAsset, unix_now};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

#[derive(sqlx::FromRow)]
struct AssetRow {
    asset_id: String,
    name: String,
    status: String,
    platform: String,
    capabilities: Json<Vec<String>>,
    last_seen_unix: i64,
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
        }
    }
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
    /// Connects to PostgreSQL and applies all embedded migrations before returning the store.
    pub async fn connect_and_migrate(database_url: &str) -> Result<Self, StoreError> {
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(database_url)
            .await?;
        Self::migrate(&pool).await?;
        Ok(Self { pool })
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
}

impl HubStore for PostgresStore {
    fn upsert_asset(&self, asset: StoredAsset) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            sqlx::query::<Postgres>(
                "INSERT INTO assets (asset_id, name, status, platform, capabilities, last_seen_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (asset_id) DO UPDATE SET \
                     name = EXCLUDED.name, \
                     status = EXCLUDED.status, \
                     platform = EXCLUDED.platform, \
                     capabilities = EXCLUDED.capabilities, \
                     last_seen_unix = EXCLUDED.last_seen_unix",
            )
            .bind(asset.asset_id)
            .bind(asset.name)
            .bind(asset.status)
            .bind(asset.platform)
            .bind(Json(asset.capabilities))
            .bind(asset.last_seen_unix)
            .execute(&self.pool)
            .await?;
            Ok(())
        })
    }

    fn list_assets(&self) -> StoreFuture<'_, Vec<StoredAsset>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<Postgres, AssetRow>(
                "SELECT asset_id, name, status, platform, capabilities, last_seen_unix \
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
                "INSERT INTO alert_incidents (asset_id, summary, active, acknowledged, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (asset_id) DO UPDATE SET \
                     summary = EXCLUDED.summary, \
                     active = EXCLUDED.active, \
                     acknowledged = EXCLUDED.acknowledged, \
                     updated_unix = EXCLUDED.updated_unix",
            )
            .bind(alert.asset_id)
            .bind(alert.summary)
            .bind(alert.active)
            .bind(alert.acknowledged)
            .bind(alert.updated_unix)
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
                     ai.updated_unix \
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
                     ai.updated_unix \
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
            let mut tx = self.pool.begin().await?;
            let row = sqlx::query_as::<Postgres, AlertRow>(
                "UPDATE alert_incidents ai \
                 SET acknowledged = TRUE, updated_unix = $2 \
                 FROM assets a \
                 WHERE ai.asset_id = $1 AND a.asset_id = ai.asset_id \
                 RETURNING \
                     ai.asset_id, \
                     a.name AS asset_name, \
                     ai.summary, \
                     ai.active, \
                     ai.acknowledged, \
                     ai.updated_unix",
            )
            .bind(asset_id.as_str())
            .bind(now)
            .fetch_optional(&mut *tx)
            .await?;

            let Some(row) = row else {
                return Err(StoreError::NotFound(asset_id));
            };

            sqlx::query::<Postgres>(
                "INSERT INTO audit_events (event_type, subject, created_unix) \
                 VALUES ($1, $2, $3)",
            )
            .bind("alert.acknowledged")
            .bind(asset_id.as_str())
            .bind(now)
            .execute(&mut *tx)
            .await?;

            tx.commit().await?;
            Ok(StoredAlert::from(row))
        })
    }

    fn export_snapshot(&self) -> StoreFuture<'_, HubSnapshot> {
        Box::pin(async move {
            let mut tx = self.pool.begin().await?;
            let asset_rows = sqlx::query_as::<Postgres, AssetRow>(
                "SELECT asset_id, name, status, platform, capabilities, last_seen_unix \
                 FROM assets \
                 ORDER BY asset_id ASC",
            )
            .fetch_all(&mut *tx)
            .await?;
            let alert_rows = sqlx::query_as::<Postgres, AlertRow>(
                "SELECT \
                     ai.asset_id, \
                     a.name AS asset_name, \
                     ai.summary, \
                     ai.active, \
                     ai.acknowledged, \
                     ai.updated_unix \
                 FROM alert_incidents ai \
                 INNER JOIN assets a ON a.asset_id = ai.asset_id \
                 ORDER BY ai.asset_id ASC",
            )
            .fetch_all(&mut *tx)
            .await?;
            tx.commit().await?;

            let assets = asset_rows.into_iter().map(StoredAsset::from).collect();
            let alerts = alert_rows.into_iter().map(StoredAlert::from).collect();
            Ok(HubSnapshot::new(assets, alerts))
        })
    }

    fn restore_snapshot(&self, snapshot: HubSnapshot) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            snapshot.validate()?;
            let mut tx = self.pool.begin().await?;
            sqlx::query::<Postgres>("DELETE FROM alert_incidents")
                .execute(&mut *tx)
                .await?;
            sqlx::query::<Postgres>("DELETE FROM assets")
                .execute(&mut *tx)
                .await?;

            for asset in snapshot.assets {
                sqlx::query::<Postgres>(
                    "INSERT INTO assets (asset_id, name, status, platform, capabilities, last_seen_unix) \
                     VALUES ($1, $2, $3, $4, $5, $6)",
                )
                .bind(asset.asset_id)
                .bind(asset.name)
                .bind(asset.status)
                .bind(asset.platform)
                .bind(Json(asset.capabilities))
                .bind(asset.last_seen_unix)
                .execute(&mut *tx)
                .await?;
            }

            for alert in snapshot.alerts {
                sqlx::query::<Postgres>(
                    "INSERT INTO alert_incidents (asset_id, summary, active, acknowledged, updated_unix) \
                     VALUES ($1, $2, $3, $4, $5)",
                )
                .bind(alert.asset_id)
                .bind(alert.summary)
                .bind(alert.active)
                .bind(alert.acknowledged)
                .bind(alert.updated_unix)
                .execute(&mut *tx)
                .await?;
            }

            tx.commit().await?;
            Ok(())
        })
    }
}
