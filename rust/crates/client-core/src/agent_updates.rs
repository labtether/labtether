//! Which agent version each device has, and updating them.

use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ClientError, HubClient};

/// Name of the Hub setting that updates the agents without a person.
pub const AUTOMATIC_SETTING: &str = "agent.automatic_updates";

const PATH: &str = "api/v2/updates/agent";

/// Answer of `GET /api/v2/updates/agent`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUpdates {
    pub hub_version: String,
    pub release: AgentRelease,
    /// Whether the Hub starts updates by itself.
    pub automatic: bool,
    /// Why it does not go on by itself, although that is turned on.
    pub automatic_stopped: Option<String>,
    pub devices: Vec<AgentVersion>,
    /// The update that runs now, else the latest one.
    pub run: Option<AgentUpdateRun>,
}

/// The agent programs that belong to this Hub.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRelease {
    pub version: String,
    /// Whether the Hub has the signed release and can hand it to devices.
    pub ready: bool,
    pub checking: bool,
    /// Whether this Hub can look for a release at all. One without a release key never can.
    pub can_check: bool,
    /// Why there is no release to hand out.
    pub problem: Option<String>,
    pub checked_unix: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentVersion {
    pub asset_id: String,
    pub name: String,
    pub version: String,
    pub connected: bool,
    /// The release is newer than what this device has.
    pub update_available: bool,
    /// Why the Hub cannot update this agent.
    pub refusal: Option<String>,
    /// The device refuses updates that no person started.
    pub only_by_hand: bool,
    pub last: Option<AgentUpdateResult>,
}

impl AgentVersion {
    /// Whether an update can be started now.
    pub fn can_update(&self) -> bool {
        self.connected && self.update_available && self.refusal.is_none()
    }
}

/// How the latest update of a device ended.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUpdateResult {
    pub ok: bool,
    /// Such as "nas01 updated to 3.0.1".
    pub message: String,
    pub at_unix: i64,
}

/// One update of one or more devices, in steps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUpdateRun {
    /// The rollout that holds the same results.
    pub plan_id: String,
    pub version: String,
    pub started_by: String,
    pub started_unix: i64,
    pub finished_unix: Option<i64>,
    /// Why it stopped, when no device failed.
    pub problem: Option<String>,
    pub devices: Vec<AgentUpdateStep>,
}

impl AgentUpdateRun {
    pub fn is_running(&self) -> bool {
        self.finished_unix.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUpdateStep {
    pub asset_id: String,
    pub name: String,
    pub state: StepState,
    /// What happened, or why nothing did.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Waiting,
    Updating,
    Updated,
    Failed,
    /// Not started, because the update ended before.
    Skipped,
}

impl HubClient {
    pub async fn agent_updates(&self) -> Result<AgentUpdates, ClientError> {
        self.read("updates/agent").await
    }

    /// Looks for the signed release now.
    pub async fn check_agent_release(&self) -> Result<AgentUpdates, ClientError> {
        let path = format!("{PATH}/check");
        self.send_json(Method::POST, &path, Option::<&()>::None)
            .await
    }

    /// Starts updating these devices: first one, then the others in groups. It stops when a
    /// device fails. The answer comes before the first device is done.
    pub async fn update_agents(&self, asset_ids: &[String]) -> Result<AgentUpdates, ClientError> {
        self.send_json(Method::POST, PATH, Some(&json!({ "asset_ids": asset_ids })))
            .await
    }

    /// Starts no further device of the update that runs now.
    pub async fn stop_agent_update(&self) -> Result<AgentUpdates, ClientError> {
        let path = format!("{PATH}/stop");
        self.send_json(Method::POST, &path, Option::<&()>::None)
            .await
    }

    /// Turns automatic updates on or off.
    pub async fn set_automatic_agent_updates(&self, on: bool) -> Result<(), ClientError> {
        let path = format!("api/v2/settings/{AUTOMATIC_SETTING}");
        let body = json!({ "value": { "type": "boolean", "value": on } });
        let _: Value = self.send_json(Method::PATCH, &path, Some(&body)).await?;
        Ok(())
    }
}
