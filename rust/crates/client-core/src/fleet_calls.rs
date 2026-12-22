//! Changes to groups, and running a saved action.

use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::endpoints::validate_path_segment;
use crate::fleet_records::GroupRecord;
use crate::hub_records::RunStep;
use crate::{ClientError, HubClient};

/// The name, description and members of a group.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GroupDraft {
    pub name: String,
    pub description: String,
    pub asset_ids: Vec<String>,
}

/// What a window on a group stops while it is open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewGroupWindow {
    pub name: String,
    pub start_unix: i64,
    pub end_unix: i64,
    pub suppress_alerts: bool,
    pub block_actions: bool,
    pub block_updates: bool,
}

/// How a saved action went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActionRun {
    pub action_id: String,
    /// `succeeded`, `failed`, or `running` when it takes longer than the Hub waits.
    pub status: String,
    pub steps: Vec<RunStep>,
}

impl HubClient {
    pub async fn add_group(&self, group: &GroupDraft) -> Result<GroupRecord, ClientError> {
        self.send_json(Method::POST, "api/v2/groups", Some(group))
            .await
    }

    pub async fn open_group_window(
        &self,
        group_id: &str,
        window: &NewGroupWindow,
    ) -> Result<(), ClientError> {
        let id = validate_path_segment(group_id, "group id")?;
        let path = format!("api/v2/groups/{id}/maintenance");
        let _: Value = self.send_json(Method::POST, &path, Some(window)).await?;
        Ok(())
    }

    /// Runs a saved action and returns what each step printed.
    pub async fn run_saved_action(&self, id: &str) -> Result<ActionRun, ClientError> {
        let id = validate_path_segment(id, "action id")?;
        let path = format!("api/v2/actions/{id}/run");
        self.send_json(Method::POST, &path, Option::<&()>::None)
            .await
    }
}
