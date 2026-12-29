//! Persistence repository for alert rules, silences, incidents, and notes (PG or SQLite).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::db_pool::DbPool;
use crate::store::StoreError;

/// Row projection for the `alert_rules` table (`0005_alerting_rules_incidents.sql`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgAlertRuleRow {
    pub id: String,
    pub name: String,
    pub metric: String,
    pub comparator: String,
    pub threshold: f64,
    pub for_secs: i64,
    pub severity: String,
    pub scope_asset_id: Option<String>,
    pub enabled: bool,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// Row projection for the `alert_silences` table (`0005_alerting_rules_incidents.sql`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgAlertSilenceRow {
    pub id: String,
    pub asset_id: Option<String>,
    pub rule_id: Option<String>,
    pub reason: String,
    pub starts_unix: i64,
    pub ends_unix: i64,
    pub created_by: String,
    pub cancelled: bool,
}

/// Row projection for the `incidents` table (`0005_alerting_rules_incidents.sql`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgIncidentRow {
    pub id: String,
    pub rule_id: String,
    pub asset_id: String,
    pub severity: String,
    pub state: String,
    pub title: String,
    pub summary: String,
    pub opened_unix: i64,
    pub acknowledged_unix: Option<i64>,
    pub resolved_unix: Option<i64>,
    pub silenced: bool,
}

/// Row projection for the `incident_notes` table (`0005_alerting_rules_incidents.sql`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgIncidentNoteRow {
    pub id: i64,
    pub incident_id: String,
    pub author: String,
    pub body: String,
    pub created_unix: i64,
}

/// Repository for alert rules, silences, incidents, and incident notes.
#[derive(Clone)]
pub struct PgAlertingRepo {
    pool: DbPool,
}

impl fmt::Debug for PgAlertingRepo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgAlertingRepo")
            .field("pool", &self.pool)
            .finish()
    }
}

impl PgAlertingRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    pub fn pool(&self) -> &DbPool {
        &self.pool
    }

    /// Inserts or updates an alert rule, preserving the original `created_unix` on conflict.
    pub async fn upsert_rule(&self, rule: &PgAlertRuleRow) -> Result<PgAlertRuleRow, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgAlertRuleRow>(
                "INSERT INTO alert_rules ( \
                     id, name, metric, comparator, threshold, for_secs, \
                     severity, scope_asset_id, enabled, created_unix, updated_unix \
                 ) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
                 ON CONFLICT (id) DO UPDATE SET \
                     name = EXCLUDED.name, \
                     metric = EXCLUDED.metric, \
                     comparator = EXCLUDED.comparator, \
                     threshold = EXCLUDED.threshold, \
                     for_secs = EXCLUDED.for_secs, \
                     severity = EXCLUDED.severity, \
                     scope_asset_id = EXCLUDED.scope_asset_id, \
                     enabled = EXCLUDED.enabled, \
                     updated_unix = EXCLUDED.updated_unix \
                 RETURNING \
                     id, name, metric, comparator, threshold, for_secs, \
                     severity, scope_asset_id, enabled, created_unix, updated_unix",
            )
            .bind(&rule.id)
            .bind(&rule.name)
            .bind(&rule.metric)
            .bind(&rule.comparator)
            .bind(rule.threshold)
            .bind(rule.for_secs)
            .bind(&rule.severity)
            .bind(&rule.scope_asset_id)
            .bind(rule.enabled)
            .bind(rule.created_unix)
            .bind(rule.updated_unix)
            .fetch_one(pool)
            .await
        })?;
        Ok(row)
    }

    /// Returns all alert rules ordered by `id ASC`.
    pub async fn list_rules(&self) -> Result<Vec<PgAlertRuleRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgAlertRuleRow>(
                "SELECT \
                     id, name, metric, comparator, threshold, for_secs, \
                     severity, scope_asset_id, enabled, created_unix, updated_unix \
                 FROM alert_rules \
                 ORDER BY id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Deletes an alert rule by id. Rule-scoped silences cascade; incidents remain intact.
    pub async fn delete_rule(&self, id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM alert_rules WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Inserts an alert silence. Database constraints enforce `ends_unix > starts_unix`.
    pub async fn insert_silence(
        &self,
        silence: &PgAlertSilenceRow,
    ) -> Result<PgAlertSilenceRow, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgAlertSilenceRow>(
                "INSERT INTO alert_silences ( \
                     id, asset_id, rule_id, reason, starts_unix, ends_unix, created_by, cancelled \
                 ) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
                 RETURNING \
                     id, asset_id, rule_id, reason, starts_unix, ends_unix, created_by, cancelled",
            )
            .bind(&silence.id)
            .bind(&silence.asset_id)
            .bind(&silence.rule_id)
            .bind(&silence.reason)
            .bind(silence.starts_unix)
            .bind(silence.ends_unix)
            .bind(&silence.created_by)
            .bind(silence.cancelled)
            .fetch_one(pool)
            .await
        })?;
        Ok(row)
    }

    /// Marks an alert silence as cancelled.
    pub async fn cancel_silence(&self, id: &str) -> Result<PgAlertSilenceRow, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgAlertSilenceRow>(
                "UPDATE alert_silences \
                 SET cancelled = TRUE \
                 WHERE id = $1 \
                 RETURNING \
                     id, asset_id, rule_id, reason, starts_unix, ends_unix, created_by, cancelled",
            )
            .bind(id)
            .fetch_optional(pool)
            .await
        })?;
        row.ok_or_else(|| StoreError::NotFound(id.to_owned()))
    }

    /// Returns uncancelled silences active at `now_unix` for `[starts_unix, ends_unix)`.
    pub async fn list_active_silences(
        &self,
        now_unix: i64,
    ) -> Result<Vec<PgAlertSilenceRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgAlertSilenceRow>(
                "SELECT \
                     id, asset_id, rule_id, reason, starts_unix, ends_unix, created_by, cancelled \
                 FROM alert_silences \
                 WHERE cancelled = FALSE \
                   AND starts_unix <= $1 \
                   AND ends_unix > $1 \
                 ORDER BY starts_unix ASC, id ASC",
            )
            .bind(now_unix)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Inserts an incident row.
    pub async fn open_incident(
        &self,
        incident: &PgIncidentRow,
    ) -> Result<PgIncidentRow, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgIncidentRow>(
                "INSERT INTO incidents ( \
                     id, rule_id, asset_id, severity, state, title, summary, \
                     opened_unix, acknowledged_unix, resolved_unix, silenced \
                 ) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
                 RETURNING \
                     id, rule_id, asset_id, severity, state, title, summary, \
                     opened_unix, acknowledged_unix, resolved_unix, silenced",
            )
            .bind(&incident.id)
            .bind(&incident.rule_id)
            .bind(&incident.asset_id)
            .bind(&incident.severity)
            .bind(&incident.state)
            .bind(&incident.title)
            .bind(&incident.summary)
            .bind(incident.opened_unix)
            .bind(incident.acknowledged_unix)
            .bind(incident.resolved_unix)
            .bind(incident.silenced)
            .fetch_one(pool)
            .await
        })?;
        Ok(row)
    }

    /// Transitions an open incident to `acknowledged`.
    pub async fn acknowledge_incident(
        &self,
        id: &str,
        now_unix: i64,
    ) -> Result<PgIncidentRow, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgIncidentRow>(
                "UPDATE incidents \
                 SET \
                     state = 'acknowledged', \
                     acknowledged_unix = CASE \
                         WHEN state = 'open' THEN $2 \
                         ELSE COALESCE(acknowledged_unix, $2) \
                     END \
                 WHERE id = $1 \
                   AND state IN ('open', 'acknowledged') \
                 RETURNING \
                     id, rule_id, asset_id, severity, state, title, summary, \
                     opened_unix, acknowledged_unix, resolved_unix, silenced",
            )
            .bind(id)
            .bind(now_unix)
            .fetch_optional(pool)
            .await
        })?;
        row.ok_or_else(|| StoreError::NotFound(id.to_owned()))
    }

    /// Transitions an incident to `resolved`, preserving `resolved_unix` if already resolved.
    pub async fn resolve_incident(
        &self,
        id: &str,
        now_unix: i64,
    ) -> Result<PgIncidentRow, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgIncidentRow>(
                "UPDATE incidents \
                 SET \
                     state = 'resolved', \
                     resolved_unix = CASE \
                         WHEN state = 'resolved' THEN COALESCE(resolved_unix, $2) \
                         ELSE $2 \
                     END \
                 WHERE id = $1 \
                 RETURNING \
                     id, rule_id, asset_id, severity, state, title, summary, \
                     opened_unix, acknowledged_unix, resolved_unix, silenced",
            )
            .bind(id)
            .bind(now_unix)
            .fetch_optional(pool)
            .await
        })?;
        row.ok_or_else(|| StoreError::NotFound(id.to_owned()))
    }

    /// Lists incidents ordered by `opened_unix DESC, id ASC`, optionally filtered by `state`.
    pub async fn list_incidents(
        &self,
        state_filter: Option<&str>,
    ) -> Result<Vec<PgIncidentRow>, StoreError> {
        let rows = match state_filter {
            Some(state) => crate::dispatch_pool!(&self.pool, |pool| {
                sqlx::query_as::<_, PgIncidentRow>(
                    "SELECT \
                         id, rule_id, asset_id, severity, state, title, summary, \
                         opened_unix, acknowledged_unix, resolved_unix, silenced \
                     FROM incidents \
                     WHERE state = $1 \
                     ORDER BY opened_unix DESC, id ASC",
                )
                .bind(state)
                .fetch_all(pool)
                .await
            })?,
            None => crate::dispatch_pool!(&self.pool, |pool| {
                sqlx::query_as::<_, PgIncidentRow>(
                    "SELECT \
                         id, rule_id, asset_id, severity, state, title, summary, \
                         opened_unix, acknowledged_unix, resolved_unix, silenced \
                     FROM incidents \
                     ORDER BY opened_unix DESC, id ASC",
                )
                .fetch_all(pool)
                .await
            })?,
        };
        Ok(rows)
    }

    /// Appends a note to an existing incident, returning [`StoreError::NotFound`] if missing.
    pub async fn add_incident_note(
        &self,
        incident_id: &str,
        author: &str,
        body: &str,
        now_unix: i64,
    ) -> Result<PgIncidentNoteRow, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgIncidentNoteRow>(
                "INSERT INTO incident_notes (incident_id, author, body, created_unix) \
                 SELECT id, $2, $3, $4 \
                 FROM incidents \
                 WHERE id = $1 \
                 RETURNING id, incident_id, author, body, created_unix",
            )
            .bind(incident_id)
            .bind(author)
            .bind(body)
            .bind(now_unix)
            .fetch_optional(pool)
            .await
        })?;
        row.ok_or_else(|| StoreError::NotFound(incident_id.to_owned()))
    }

    /// Lists notes for an incident ordered by `created_unix ASC, id ASC`.
    pub async fn list_incident_notes(
        &self,
        incident_id: &str,
    ) -> Result<Vec<PgIncidentNoteRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgIncidentNoteRow>(
                "SELECT id, incident_id, author, body, created_unix \
                 FROM incident_notes \
                 WHERE incident_id = $1 \
                 ORDER BY created_unix ASC, id ASC",
            )
            .bind(incident_id)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }
}
