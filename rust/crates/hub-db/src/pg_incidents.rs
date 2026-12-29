//! Device incidents persistence, and the audit entries that belong into their timeline.

use std::fmt;

use serde_json::Value;
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, Postgres, Sqlite};

use crate::db_pool::DbPool;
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
    pool: DbPool,
}

impl fmt::Debug for PgDeviceIncidents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PgDeviceIncidents")
    }
}

impl PgDeviceIncidents {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    pub async fn save(&self, incident: PgIncidentDocument) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO device_incidents (id, status, opened_unix, updated_unix, data) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (id) DO UPDATE SET \
                     status = EXCLUDED.status, \
                     updated_unix = EXCLUDED.updated_unix, \
                     data = EXCLUDED.data",
            )
            .bind(&incident.id)
            .bind(&incident.status)
            .bind(incident.opened_unix)
            .bind(incident.updated_unix)
            .bind(Json(&incident.data))
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM device_incidents WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|_| ())
        })?;
        Ok(())
    }

    pub async fn list(&self) -> Result<Vec<Value>, StoreError> {
        let rows: Vec<Json<Value>> = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_scalar::<_, Json<Value>>(
                "SELECT data FROM device_incidents ORDER BY opened_unix ASC, id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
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
        match &self.pool {
            DbPool::Postgres(pool) => {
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
                .fetch_all(pool)
                .await?;
                Ok(rows)
            }
            DbPool::Sqlite(pool) => {
                if devices.is_empty() && names.is_empty() {
                    return Ok(Vec::new());
                }
                let mut clauses = Vec::new();
                let mut next_param = 4usize;
                if !devices.is_empty() {
                    let ph: Vec<String> = (next_param..next_param + devices.len())
                        .map(|i| format!("${i}"))
                        .collect();
                    next_param += devices.len();
                    clauses.push(format!("target IN ({})", ph.join(", ")));
                }
                if !names.is_empty() {
                    let ph: Vec<String> = (next_param..next_param + names.len())
                        .map(|i| format!("${i}"))
                        .collect();
                    clauses.push(format!(
                        "(action LIKE 'container.%' AND CASE WHEN instr(target, ' on ') > 0 \
                          THEN substr(target, instr(target, ' on ') + 4) ELSE '' END IN ({}))",
                        ph.join(", ")
                    ));
                }
                let sql = format!(
                    "SELECT seq, actor, action, target, outcome, detail, created_unix, prev_hash, entry_hash \
                     FROM audit_chain \
                     WHERE created_unix BETWEEN $1 AND $2 AND ({}) \
                     ORDER BY seq DESC \
                     LIMIT $3",
                    clauses.join(" OR ")
                );
                let mut q = sqlx::query_as::<Sqlite, PgAuditChainRow>(AssertSqlSafe(sql))
                    .bind(from_unix)
                    .bind(to_unix)
                    .bind(limit);
                for dev in devices {
                    q = q.bind(dev.as_str());
                }
                for name in names {
                    q = q.bind(name.as_str());
                }
                Ok(q.fetch_all(pool).await?)
            }
        }
    }
}
