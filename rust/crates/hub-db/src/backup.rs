//! Serializable JSON backup snapshots and restore validation for Hub storage.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::{StoreError, StoredAlert, StoredAsset, unix_now};

/// Legacy JSON snapshot schema version covering `assets` and `alert_incidents`.
pub const SNAPSHOT_FORMAT_VERSION_V1: u32 = 1;

/// Current JSON snapshot schema version covering the PostgreSQL tables of [`ALL_BACKUP_TABLES`].
pub const SNAPSHOT_FORMAT_VERSION: u32 = 2;

/// PostgreSQL tables in a backup, in foreign-key dependency order (parents before children).
pub const ALL_BACKUP_TABLES: &[&str] = &[
    "assets",
    "alert_incidents",
    "audit_events",
    "users",
    "sessions",
    "api_keys",
    "encrypted_secrets",
    "enrollment_tokens",
    "agent_certificates",
    "agent_credentials",
    "docker_hosts",
    "docker_registries",
    "pending_container_swaps",
    "connections",
    "consoles",
    "user_two_factor",
    "sso_identities",
    "sso_settings",
    "asset_groups",
    "asset_group_members",
    "maintenance_windows",
    "failover_policies",
    "topology_edges",
    "alert_rules",
    "alert_silences",
    "incidents",
    "incident_notes",
    "device_incidents",
    "saved_actions",
    "schedules",
    "webhooks",
    "webhook_deliveries",
    "job_queue",
    "metric_points",
    "log_entries",
    "synthetic_checks",
    "synthetic_results",
    "audit_chain",
    "service_catalog",
    "update_plans",
    "update_targets",
    "power_requests",
    "runtime_settings",
    "notification_channels",
    "notification_deliveries",
    "push_phones",
    "live_activity_registrations",
];

/// Point-in-time JSON backup snapshot of Hub storage.
///
/// Format version `2` carries full row dumps for all of these PostgreSQL tables in `tables`
/// alongside the top-level `assets` and `alerts` projections. Format version `1`
/// snapshots (`assets` and `alerts` only) remain accepted on restore.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubSnapshot {
    pub format_version: u32,
    pub exported_unix: i64,
    pub assets: Vec<StoredAsset>,
    pub alerts: Vec<StoredAlert>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tables: BTreeMap<String, Vec<Value>>,
}

impl HubSnapshot {
    pub fn new(assets: Vec<StoredAsset>, alerts: Vec<StoredAlert>) -> Self {
        Self {
            format_version: SNAPSHOT_FORMAT_VERSION,
            exported_unix: unix_now(),
            assets,
            alerts,
            tables: BTreeMap::new(),
        }
    }

    pub fn with_tables(
        assets: Vec<StoredAsset>,
        alerts: Vec<StoredAlert>,
        tables: BTreeMap<String, Vec<Value>>,
    ) -> Self {
        Self {
            format_version: SNAPSHOT_FORMAT_VERSION,
            exported_unix: unix_now(),
            assets,
            alerts,
            tables,
        }
    }

    pub fn validate(&self) -> Result<(), StoreError> {
        if self.format_version != SNAPSHOT_FORMAT_VERSION
            && self.format_version != SNAPSHOT_FORMAT_VERSION_V1
        {
            return Err(StoreError::InvalidSnapshot(format!(
                "unsupported snapshot version {}",
                self.format_version
            )));
        }
        if self.format_version == SNAPSHOT_FORMAT_VERSION_V1 && !self.tables.is_empty() {
            return Err(StoreError::InvalidSnapshot(
                "format_version 1 snapshot must not include tables map".to_owned(),
            ));
        }
        let allowed_tables: BTreeSet<&str> = ALL_BACKUP_TABLES.iter().copied().collect();
        for (table, rows) in &self.tables {
            if !allowed_tables.contains(table.as_str()) {
                return Err(StoreError::InvalidSnapshot(format!(
                    "snapshot contains unknown table '{table}'"
                )));
            }
            for row in rows {
                if !row.is_object() {
                    return Err(StoreError::InvalidSnapshot(format!(
                        "snapshot table '{table}' contains a non-object row"
                    )));
                }
            }
        }
        let mut seen_assets = BTreeSet::new();
        for asset in &self.assets {
            if asset.asset_id.trim().is_empty() {
                return Err(StoreError::InvalidSnapshot(
                    "snapshot contains an asset with an empty asset_id".to_owned(),
                ));
            }
            if !seen_assets.insert(asset.asset_id.as_str()) {
                return Err(StoreError::InvalidSnapshot(format!(
                    "duplicate asset_id '{}'",
                    asset.asset_id
                )));
            }
        }
        let mut seen_alerts = BTreeSet::new();
        for alert in &self.alerts {
            if !seen_assets.contains(alert.asset_id.as_str()) {
                return Err(StoreError::InvalidSnapshot(format!(
                    "alert references missing asset '{}'",
                    alert.asset_id
                )));
            }
            if !seen_alerts.insert(alert.asset_id.as_str()) {
                return Err(StoreError::InvalidSnapshot(format!(
                    "duplicate alert for asset '{}'",
                    alert.asset_id
                )));
            }
        }
        Ok(())
    }

    pub fn to_json_vec(&self) -> Result<Vec<u8>, StoreError> {
        Ok(serde_json::to_vec_pretty(self)?)
    }

    pub fn from_json_slice(bytes: &[u8]) -> Result<Self, StoreError> {
        let snapshot: Self = serde_json::from_slice(bytes)?;
        snapshot.validate()?;
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::json;

    use super::{
        ALL_BACKUP_TABLES, HubSnapshot, SNAPSHOT_FORMAT_VERSION, SNAPSHOT_FORMAT_VERSION_V1,
    };
    use crate::postgres::MIGRATOR;
    use crate::sqlite::SQLITE_MIGRATOR;
    use crate::store::StoreError;

    /// Risk: a migration adds a table that nobody adds to the backup, or SQLite and PostgreSQL
    /// schemas diverge so cross-backend backup/restore breaks silently.
    #[test]
    fn backup_holds_every_table_the_migrations_create() {
        const CREATE: &str = "CREATE TABLE IF NOT EXISTS ";
        // Recordings can be larger than everything else, so a backup leaves them out.
        const LEFT_OUT: [&str; 2] = ["session_recordings", "session_recording_parts"];
        let saved: BTreeSet<&str> = ALL_BACKUP_TABLES.iter().copied().collect();
        assert_eq!(
            saved.len(),
            ALL_BACKUP_TABLES.len(),
            "a table is listed twice"
        );
        for (label, migrator) in [("postgres", &MIGRATOR), ("sqlite", &SQLITE_MIGRATOR)] {
            let created: BTreeSet<&str> = migrator
                .iter()
                .flat_map(|migration| migration.sql.as_str().lines())
                .filter_map(|line| line.strip_prefix(CREATE)?.split([' ', '(']).next())
                .filter(|table| !LEFT_OUT.contains(table))
                .collect();
            assert_eq!(
                created, saved,
                "{label} schema tables diverged from backup list"
            );
        }
    }

    /// Risk: breaking v1 restore compatibility would cause silent data loss on disaster
    /// recovery or upgrades.
    #[test]
    fn snapshot_rejects_unknown_tables_and_preserves_v1_restore() {
        let v1_json = br#"{
            "format_version": 1,
            "exported_unix": 1700000000,
            "assets": [{
                "asset_id": "node-01",
                "name": "nas01",
                "status": "online",
                "platform": "linux",
                "capabilities": ["terminal"],
                "last_seen_unix": 1700000000
            }],
            "alerts": []
        }"#;
        let v1 = HubSnapshot::from_json_slice(v1_json).expect("v1 snapshot must decode");
        assert_eq!(v1.format_version, SNAPSHOT_FORMAT_VERSION_V1);
        assert!(v1.tables.is_empty());

        let mut tables = BTreeMap::new();
        tables.insert("users".to_owned(), vec![json!({"id": "u1"})]);
        let v2 = HubSnapshot::with_tables(Vec::new(), Vec::new(), tables);
        assert_eq!(v2.format_version, SNAPSHOT_FORMAT_VERSION);
        assert!(v2.validate().is_ok());

        let mut bad_tables = BTreeMap::new();
        bad_tables.insert("unknown_table".to_owned(), vec![json!({"id": "1"})]);
        let bad = HubSnapshot::with_tables(Vec::new(), Vec::new(), bad_tables);
        assert!(matches!(
            bad.validate(),
            Err(StoreError::InvalidSnapshot(_))
        ));
    }
}
