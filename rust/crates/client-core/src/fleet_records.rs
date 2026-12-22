//! Groups, saved actions and schedules with every field the Hub sends about them.
//!
//! The summaries in [`crate::endpoints`] leave out members, maintenance windows, run times and
//! what a schedule runs.

use serde::{Deserialize, Serialize};

use crate::record_edits::StepRecord;
use crate::{ClientError, HubClient};

/// A maintenance window of a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceWindow {
    #[serde(default)]
    pub id: String,
    pub start_unix: i64,
    pub end_unix: i64,
    #[serde(default)]
    pub suppress_alerts: bool,
    #[serde(default)]
    pub block_actions: bool,
    #[serde(default)]
    pub block_updates: bool,
}

/// A group from `GET /api/v2/groups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub maintenance_windows: Vec<MaintenanceWindow>,
    /// Goes back to the Hub with a change, so that it can tell when somebody else was faster.
    #[serde(default)]
    pub version: String,
}

/// A saved action from `GET /api/v2/actions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub steps: Vec<StepRecord>,
    #[serde(default)]
    pub step_count: u32,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub last_run_unix: Option<i64>,
    #[serde(default)]
    pub last_run_status: Option<String>,
    #[serde(default)]
    pub last_run_error: Option<String>,
    /// Stands for what a person can change. A change must name it.
    #[serde(default)]
    pub version: String,
}

/// A schedule from `GET /api/v2/schedules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRecord {
    pub id: String,
    pub name: String,
    pub cron_expr: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub action_id: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub next_run_unix: Option<i64>,
    #[serde(default)]
    pub last_run_unix: Option<i64>,
    #[serde(default)]
    pub last_run_status: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    /// Stands for what a person can change. A change must name it.
    #[serde(default)]
    pub version: String,
}

impl HubClient {
    pub async fn list_group_records(&self) -> Result<Vec<GroupRecord>, ClientError> {
        self.get_list("api/v2/groups").await
    }

    pub async fn list_action_records(&self) -> Result<Vec<ActionRecord>, ClientError> {
        self.get_list("api/v2/actions").await
    }

    pub async fn list_schedule_records(&self) -> Result<Vec<ScheduleRecord>, ClientError> {
        self.get_list("api/v2/schedules").await
    }
}
