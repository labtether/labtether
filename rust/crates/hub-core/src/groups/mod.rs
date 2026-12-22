//! Host groups, maintenance windows, failover evaluation, and dependency topology.

mod manager;
mod topology;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use labtether_protocol::canonical_enrollment_asset_id;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use manager::GroupManager;
pub use topology::TopologyStore;

pub const MAX_EXPECTED_ASSET_COUNT: u32 = 1_000_000;
pub const MAX_REQUIRED_PLATFORMS: usize = 32;
pub const MAX_PLATFORM_NAME_LENGTH: usize = 64;
const MAX_ID_BYTES: usize = 128;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum GroupError {
    #[error("invalid identifier for {field}")]
    InvalidId { field: &'static str },
    #[error("group name is required")]
    EmptyName,
    #[error("group name already exists: {0}")]
    DuplicateName(String),
    #[error("duplicate {entity} id: {id}")]
    DuplicateId { entity: &'static str, id: String },
    #[error("group not found: {0}")]
    GroupNotFound(String),
    #[error("maintenance window not found: {0}")]
    WindowNotFound(String),
    #[error(
        "invalid maintenance window: end time {ends_unix} must be after start time {starts_unix}"
    )]
    InvalidWindowRange { starts_unix: i64, ends_unix: i64 },
    #[error("invalid group profile: {0}")]
    InvalidProfile(String),
    #[error("invalid failover policy: {0}")]
    InvalidFailoverPolicy(String),
    #[error("failover policy not found for group: {0}")]
    FailoverPolicyNotFound(String),
    #[error("edge cannot reference the same asset: {0}")]
    SelfLoop(String),
    #[error("adding {source_asset_id} -> {target_asset_id} ({relation}) would create a cycle")]
    CycleDetected {
        source_asset_id: String,
        target_asset_id: String,
        relation: TopologyRelation,
    },
    #[error("edge not found: {source_asset_id} -> {target_asset_id} ({relation})")]
    EdgeNotFound {
        source_asset_id: String,
        target_asset_id: String,
        relation: TopologyRelation,
    },
    #[error("invalid edge latency: must be finite and non-negative")]
    InvalidLatency,
    #[error("unknown topology relation: {0}")]
    UnknownRelation(String),
}

/// Validated group health expectations stored as JSONB in `asset_groups.profile`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GroupProfile {
    pub expected_asset_count: Option<u32>,
    pub min_online_percent: Option<f64>,
    pub required_platforms: Vec<String>,
}

impl GroupProfile {
    /// Validates limits and returns a normalized copy with deduplicated lowercase platforms.
    pub fn validate_and_normalize(&self) -> Result<Self, GroupError> {
        if let Some(count) = self.expected_asset_count
            && count > MAX_EXPECTED_ASSET_COUNT
        {
            return Err(GroupError::InvalidProfile(format!(
                "expected_asset_count must be between 0 and {MAX_EXPECTED_ASSET_COUNT}"
            )));
        }
        if let Some(percent) = self.min_online_percent
            && (!percent.is_finite() || !(0.0..=100.0).contains(&percent))
        {
            return Err(GroupError::InvalidProfile(
                "min_online_percent must be a finite number from 0 to 100".to_owned(),
            ));
        }
        if self.required_platforms.len() > MAX_REQUIRED_PLATFORMS {
            return Err(GroupError::InvalidProfile(format!(
                "required_platforms exceeds {MAX_REQUIRED_PLATFORMS} entries"
            )));
        }

        let mut seen = BTreeSet::new();
        let mut platforms = Vec::with_capacity(self.required_platforms.len());
        for raw in &self.required_platforms {
            let value = raw.trim().to_ascii_lowercase();
            if value.is_empty() || value.len() > MAX_PLATFORM_NAME_LENGTH {
                return Err(GroupError::InvalidProfile(format!(
                    "required platform names must be 1-{MAX_PLATFORM_NAME_LENGTH} bytes"
                )));
            }
            if value.chars().any(char::is_control) {
                return Err(GroupError::InvalidProfile(
                    "required platform names cannot contain control characters".to_owned(),
                ));
            }
            if seen.insert(value.clone()) {
                platforms.push(value);
            }
        }

        Ok(Self {
            expected_asset_count: self.expected_asset_count,
            min_online_percent: self.min_online_percent,
            required_platforms: platforms,
        })
    }
}

/// Whether `text` looks like the id of a group. New devices cannot use such an id or name,
/// also when that group was deleted, so what was meant for a group never reaches a device.
pub fn is_group_id(text: &str) -> bool {
    let text = text.trim().to_ascii_lowercase();
    let number = text.strip_prefix("grp-").unwrap_or_default();
    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
}

/// Named group of assets with an optional health profile and sorted member IDs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostGroup {
    pub id: String,
    pub name: String,
    pub description: String,
    pub profile: GroupProfile,
    pub member_asset_ids: Vec<String>,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// Half-open change-control window `[starts_unix, ends_unix)` scoped to a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceWindow {
    pub id: String,
    pub group_id: String,
    pub reason: String,
    pub starts_unix: i64,
    pub ends_unix: i64,
    pub suppress_alerts: bool,
    pub block_power_actions: bool,
    pub created_by: String,
    pub cancelled: bool,
}

impl MaintenanceWindow {
    /// Returns true when the window is uncancelled and covers `now_unix` in `[starts_unix, ends_unix)`.
    pub fn is_active_at(&self, now_unix: i64) -> bool {
        !self.cancelled && now_unix >= self.starts_unix && now_unix < self.ends_unix
    }
}

/// Effective maintenance flags for one asset combined across all active group windows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceStatus {
    pub in_maintenance: bool,
    pub suppress_alerts: bool,
    pub block_power_actions: bool,
    pub active_window_ids: Vec<String>,
}

/// Primary/standby failover configuration for a host group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailoverPolicy {
    pub id: String,
    pub group_id: String,
    pub primary_asset_id: String,
    pub standby_asset_ids: Vec<String>,
    pub health_quorum: usize,
    pub auto_failover: bool,
}

/// Outcome of evaluating a group's failover policy against currently online assets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum FailoverDecision {
    StayOnPrimary {
        primary_asset_id: String,
        online_count: usize,
        health_quorum: usize,
    },
    Failover {
        from_asset_id: String,
        to_asset_id: String,
        online_count: usize,
        health_quorum: usize,
        auto_failover: bool,
    },
    QuorumNotMet {
        primary_asset_id: String,
        online_count: usize,
        health_quorum: usize,
    },
    NoHealthyStandby {
        primary_asset_id: String,
        online_count: usize,
        health_quorum: usize,
    },
}

/// Relationship type between two assets in the topology graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopologyRelation {
    DependsOn,
    HostedOn,
    ConnectsTo,
    ReplicatesTo,
}

impl TopologyRelation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DependsOn => "depends_on",
            Self::HostedOn => "hosted_on",
            Self::ConnectsTo => "connects_to",
            Self::ReplicatesTo => "replicates_to",
        }
    }

    /// Returns true for relations whose combined subgraph must remain acyclic.
    pub const fn is_acyclic(self) -> bool {
        matches!(self, Self::DependsOn | Self::HostedOn)
    }

    /// Returns true when failure impact flows from `target` to `source`.
    ///
    /// For `DependsOn` and `HostedOn`, the source relies on the target, so losing
    /// the target affects the source. `ConnectsTo` and `ReplicatesTo` flow forward.
    pub const fn impact_flows_reverse(self) -> bool {
        matches!(self, Self::DependsOn | Self::HostedOn)
    }
}

impl fmt::Display for TopologyRelation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TopologyRelation {
    type Err = GroupError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "depends_on" => Ok(Self::DependsOn),
            "hosted_on" => Ok(Self::HostedOn),
            "connects_to" => Ok(Self::ConnectsTo),
            "replicates_to" => Ok(Self::ReplicatesTo),
            other => Err(GroupError::UnknownRelation(other.to_owned())),
        }
    }
}

/// Directed edge between two canonical asset IDs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopologyEdge {
    pub source_asset_id: String,
    pub target_asset_id: String,
    pub relation: TopologyRelation,
    pub latency_ms: Option<f64>,
    pub updated_unix: i64,
}

/// Serializable topology snapshot for API and UI rendering.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TopologyGraph {
    pub nodes: Vec<String>,
    pub edges: Vec<TopologyEdge>,
}

/// One downstream asset affected by a failure at `ImpactReport::root_asset_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactNode {
    pub asset_id: String,
    pub depth: usize,
    pub via_relation: TopologyRelation,
}

/// BFS blast-radius traversal result ordered by `(depth, asset_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactReport {
    pub root_asset_id: String,
    pub affected: Vec<ImpactNode>,
}

pub(crate) fn normalize_id(raw: &str, field: &'static str) -> Result<String, GroupError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_BYTES || trimmed.chars().any(char::is_control) {
        return Err(GroupError::InvalidId { field });
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn normalize_asset_id(raw: &str, field: &'static str) -> Result<String, GroupError> {
    let canonical = canonical_enrollment_asset_id(raw);
    if canonical.is_empty() {
        return Err(GroupError::InvalidId { field });
    }
    Ok(canonical)
}
