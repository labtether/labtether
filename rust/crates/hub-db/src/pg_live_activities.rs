//! Repository for `live_activity_registrations` (`0062_live_activity_registrations.sql`).

use std::fmt;

use crate::db_pool::DbPool;
use crate::store::StoreError;

/// Persisted incident Live Activity registration row.
#[derive(Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgLiveActivityRow {
    pub incident_id: String,
    pub activity_id: String,
    pub registration_id: String,
    pub device_id: String,
    pub push_transport: String,
    pub relay_registration_id: Option<String>,
    pub owner_user_id: String,
    pub updated_at: i64,
    pub expires_at: i64,
}

impl fmt::Debug for PgLiveActivityRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgLiveActivityRow")
            .field("incident_id", &self.incident_id)
            .field("activity_id", &self.activity_id)
            .field("registration_id", &self.registration_id)
            .field("device_id", &self.device_id)
            .field("push_transport", &self.push_transport)
            .field(
                "relay_registration_id",
                &self.relay_registration_id.as_ref().map(|_| "[redacted]"),
            )
            .field("owner_user_id", &self.owner_user_id)
            .field("updated_at", &self.updated_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Repository for iOS incident Live Activity push registrations (PostgreSQL or SQLite).
#[derive(Clone)]
pub struct PgLiveActivitiesRepo {
    pool: DbPool,
}

impl fmt::Debug for PgLiveActivitiesRepo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgLiveActivitiesRepo")
            .field("pool", &self.pool)
            .finish()
    }
}

impl PgLiveActivitiesRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    /// Inserts or updates one incident Live Activity registration.
    pub async fn upsert(&self, row: &PgLiveActivityRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO live_activity_registrations \
                     (incident_id, activity_id, registration_id, device_id, push_transport, \
                      relay_registration_id, owner_user_id, updated_at, expires_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
                 ON CONFLICT (incident_id, activity_id) DO UPDATE SET \
                     registration_id = EXCLUDED.registration_id, \
                     device_id = EXCLUDED.device_id, \
                     push_transport = EXCLUDED.push_transport, \
                     relay_registration_id = EXCLUDED.relay_registration_id, \
                     owner_user_id = EXCLUDED.owner_user_id, \
                     updated_at = EXCLUDED.updated_at, \
                     expires_at = EXCLUDED.expires_at",
            )
            .bind(row.incident_id.as_str())
            .bind(row.activity_id.as_str())
            .bind(row.registration_id.as_str())
            .bind(row.device_id.as_str())
            .bind(row.push_transport.as_str())
            .bind(row.relay_registration_id.as_deref())
            .bind(row.owner_user_id.as_str())
            .bind(row.updated_at)
            .bind(row.expires_at)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Removes one registration by `(incident_id, activity_id)`.
    pub async fn delete(&self, incident_id: &str, activity_id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "DELETE FROM live_activity_registrations \
                 WHERE incident_id = $1 AND activity_id = $2",
            )
            .bind(incident_id)
            .bind(activity_id)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Removes every Live Activity registration owned by `owner_user_id`.
    pub async fn delete_for_owner(&self, owner_user_id: &str) -> Result<u64, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM live_activity_registrations WHERE owner_user_id = $1")
                .bind(owner_user_id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected)
    }

    /// Removes registrations whose `expires_at` is at or before `now_unix`.
    pub async fn prune_expired(&self, now_unix: i64) -> Result<u64, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM live_activity_registrations WHERE expires_at <= $1")
                .bind(now_unix)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected)
    }

    /// Lists all registrations that have not expired at `now_unix`.
    pub async fn list_unexpired(
        &self,
        now_unix: i64,
    ) -> Result<Vec<PgLiveActivityRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgLiveActivityRow>(
                "SELECT incident_id, activity_id, registration_id, device_id, push_transport, \
                        relay_registration_id, owner_user_id, updated_at, expires_at \
                 FROM live_activity_registrations \
                 WHERE expires_at > $1 \
                 ORDER BY incident_id ASC, activity_id ASC",
            )
            .bind(now_unix)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::PgLiveActivityRow;

    /// Risk: relay registration IDs printed in Debug logs leak push capabilities.
    #[test]
    fn debug_redacts_relay_registration_id() {
        let relay = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde";
        let row = PgLiveActivityRow {
            incident_id: "inc-1".to_owned(),
            activity_id: "act-1".to_owned(),
            registration_id: "lat_1".to_owned(),
            device_id: "ios-1".to_owned(),
            push_transport: "relay".to_owned(),
            relay_registration_id: Some(relay.to_owned()),
            owner_user_id: "usr-1".to_owned(),
            updated_at: 100,
            expires_at: 200,
        };
        let shown = format!("{row:?}");
        assert!(!shown.contains(relay), "{shown}");
        assert!(shown.contains("[redacted]"), "{shown}");
    }
}
