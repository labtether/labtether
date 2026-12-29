//! Row types for asset groups, maintenance windows, failover policies, and topology edges.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;

/// Row stored in `asset_groups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgAssetGroupRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub profile: Value,
    pub created_unix: i64,
    pub updated_unix: i64,
}

#[derive(sqlx::FromRow)]
pub(crate) struct DbAssetGroupRow {
    id: String,
    name: String,
    description: String,
    profile: Json<Value>,
    created_unix: i64,
    updated_unix: i64,
}

impl From<DbAssetGroupRow> for PgAssetGroupRow {
    fn from(row: DbAssetGroupRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            description: row.description,
            profile: row.profile.0,
            created_unix: row.created_unix,
            updated_unix: row.updated_unix,
        }
    }
}

/// A changed group and the saved targets that name it, stored together.
#[derive(Debug, Clone)]
pub struct PgGroupEdit {
    pub group: PgAssetGroupRow,
    /// `None` leaves the members as they are.
    pub members: Option<Vec<String>>,
    pub targets: PgSavedTargets,
}

/// New targets of what is saved, as JSON by the id of what they belong to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PgSavedTargets {
    /// New `targets` by schedule id.
    pub schedule_targets: Vec<(String, Value)>,
    /// New `steps` by action id.
    pub action_steps: Vec<(String, Value)>,
    /// New `plan_targets` by update plan id.
    pub plan_targets: Vec<(String, Value)>,
}

/// Row stored in `maintenance_windows`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgMaintenanceWindowRow {
    pub id: String,
    pub group_id: String,
    pub reason: String,
    pub starts_unix: i64,
    pub ends_unix: i64,
    pub suppress_alerts: bool,
    pub block_power_actions: bool,
    pub block_updates: Option<bool>,
    pub created_by: String,
    pub cancelled: bool,
}

/// Row stored in `failover_policies`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgFailoverPolicyRow {
    pub id: String,
    pub group_id: String,
    pub primary_asset_id: String,
    pub standby_asset_ids: Vec<String>,
    pub health_quorum: i32,
    pub auto_failover: bool,
}

#[derive(sqlx::FromRow)]
pub(crate) struct DbFailoverPolicyRow {
    id: String,
    group_id: String,
    primary_asset_id: String,
    standby_asset_ids: Json<Vec<String>>,
    health_quorum: i32,
    auto_failover: bool,
}

impl From<DbFailoverPolicyRow> for PgFailoverPolicyRow {
    fn from(row: DbFailoverPolicyRow) -> Self {
        Self {
            id: row.id,
            group_id: row.group_id,
            primary_asset_id: row.primary_asset_id,
            standby_asset_ids: row.standby_asset_ids.0,
            health_quorum: row.health_quorum,
            auto_failover: row.auto_failover,
        }
    }
}

/// Row stored in `topology_edges`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgTopologyEdgeRow {
    pub source_asset_id: String,
    pub target_asset_id: String,
    pub relation: String,
    pub latency_ms: Option<f64>,
    pub updated_unix: i64,
}
