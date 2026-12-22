//! Incidents of devices in PostgreSQL, and the audit entries that belong into their timeline.

use std::fmt;

use serde_json::Value;
use sqlx::types::Json;
use sqlx::{PgPool, Postgres};

use crate::pg_telemetry_ops::PgAuditChainRow;
use crate::store::StoreError;

/// An incident as it is stored. `data` holds all of it.
#[derive(Debug, Clone, PartialEq)]
pub struct PgIncidentDocument {
    pub id: String,
    pub status: String,
    pub opened_unix: i64,
    pub updated_unix: i64,
    pub data: Value,
}

#[derive(Clone)]
pub struct PgDeviceIncidents {
    pool: PgPool,
}

impl fmt::Debug for PgDeviceIncidents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PgDeviceIncidents")
    }
}

impl PgDeviceIncidents {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn save(&self, incident: PgIncidentDocument) -> Result<(), StoreError> {
        sqlx::query::<Postgres>(
            "INSERT INTO device_incidents (id, status, opened_unix, updated_unix, data) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (id) DO UPDATE SET \
                 status = EXCLUDED.status, \
                 updated_unix = EXCLUDED.updated_unix, \
                 data = EXCLUDED.data",
        )
        .bind(incident.id)
        .bind(incident.status)
        .bind(incident.opened_unix)
        .bind(incident.updated_unix)
        .bind(Json(incident.data))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> Result<(), StoreError> {
        sqlx::query::<Postgres>("DELETE FROM device_incidents WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn list(&self) -> Result<Vec<Value>, StoreError> {
        let rows: Vec<Json<Value>> = sqlx::query_scalar::<Postgres, _>(
            "SELECT data FROM device_incidents ORDER BY opened_unix ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|row| row.0).collect())
    }

    /// The newest audit entries about devices between two times, newest first. The target of an
    /// entry is the ID of the device, or `<container> on <name>` for a Docker host.
    pub async fn audit_of_devices(
        &self,
        devices: &[String],
        names: &[String],
        from_unix: i64,
        to_unix: i64,
        limit: i64,
    ) -> Result<Vec<PgAuditChainRow>, StoreError> {
        let rows = sqlx::query_as::<Postgres, PgAuditChainRow>(
            "SELECT seq, actor, action, target, outcome, detail, created_unix, prev_hash, entry_hash \
             FROM audit_chain \
             WHERE created_unix BETWEEN $3 AND $4 \
               AND (target = ANY($1) \
                    OR (action LIKE 'container.%' AND split_part(target, ' on ', 2) = ANY($2))) \
             ORDER BY seq DESC \
             LIMIT $5",
        )
        .bind(devices)
        .bind(names)
        .bind(from_unix)
        .bind(to_unix)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }
}
