//! Compose stacks on devices that can run them.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

const PATH: &str = "api/v2/stacks";
const NOTHING: Option<&()> = None;

/// All stacks from `GET /api/v2/stacks`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StackList {
    pub stacks: Vec<StackRecord>,
    /// Devices that can run a stack.
    pub devices: Vec<StackDevice>,
    /// Why a device has no stacks in the list, one sentence each.
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StackDevice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StackRecord {
    pub name: String,
    /// The device whose agent runs Compose. `None` when only a Docker host lists it.
    pub device_id: Option<String>,
    /// Name of the device or of the Docker host.
    pub host_name: String,
    /// LabTether made it and holds its Compose file.
    pub managed: bool,
    /// Whether this managed stack has a saved `.env` file beside its Compose file.
    pub has_env: bool,
    /// Compose file of a stack that was made elsewhere.
    pub file: Option<String>,
    pub containers: Vec<StackContainer>,
    pub last_run: Option<StackRun>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StackContainer {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
}

/// The last thing LabTether did with a stack.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StackRun {
    /// `deploy`, `start`, `stop`, `update` or `remove`.
    pub action: String,
    /// `None` while it runs.
    pub ok: Option<bool>,
    pub started_unix: i64,
    pub finished_unix: Option<i64>,
}

/// Compose text and optional `.env` file of a stack. Both can hold passwords.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StackText {
    pub text: String,
    /// The `.env` file beside `docker-compose.yml` on the agent. A change without it keeps the
    /// saved one; empty text removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// The stack may take the place of one with the same name.
    pub replace: bool,
    /// Which text this one was made from. The Hub refuses it with the code `changed` when the
    /// stack has another one by now. Without a version it takes the place of any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl fmt::Debug for StackText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StackText")
            .field("has_env", &self.env.is_some())
            .field("replace", &self.replace)
            .finish_non_exhaustive()
    }
}

/// How a change of a stack went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StackAnswer {
    /// `None` when Compose still runs. The list shows how it ends.
    pub ok: Option<bool>,
    /// The end of what Compose wrote.
    pub output: String,
}

fn stack_path(device: &str, name: &str) -> Result<String, ClientError> {
    let device = validate_path_segment(device, "device id")?;
    let name = validate_path_segment(name, "stack name")?;
    Ok(format!("{PATH}/{device}/{name}"))
}

impl HubClient {
    pub async fn stacks(&self) -> Result<StackList, ClientError> {
        self.send_json(Method::GET, PATH, NOTHING).await
    }

    /// Reads the Compose text of a stack that LabTether made.
    pub async fn stack_text(&self, device: &str, name: &str) -> Result<StackText, ClientError> {
        let path = format!("{}/file", stack_path(device, name)?);
        self.send_json(Method::GET, &path, NOTHING).await
    }

    /// Reads how the last run of a stack went and what Compose wrote.
    pub async fn stack_output(&self, device: &str, name: &str) -> Result<StackAnswer, ClientError> {
        let path = format!("{}/output", stack_path(device, name)?);
        self.send_json(Method::GET, &path, NOTHING).await
    }

    /// Asks Compose whether it understands the text. Nothing is changed.
    pub async fn check_stack(
        &self,
        device: &str,
        name: &str,
        text: &StackText,
    ) -> Result<StackAnswer, ClientError> {
        let path = format!("{}/check", stack_path(device, name)?);
        self.send_json(Method::POST, &path, Some(text)).await
    }

    /// Creates a stack, or changes one that LabTether made when `text.replace` is set.
    pub async fn deploy_stack(
        &self,
        device: &str,
        name: &str,
        text: &StackText,
    ) -> Result<StackAnswer, ClientError> {
        let path = stack_path(device, name)?;
        self.send_json(Method::PUT, &path, Some(text)).await
    }

    /// `action` is `start`, `stop` or `update`.
    pub async fn stack_action(
        &self,
        device: &str,
        name: &str,
        action: &str,
    ) -> Result<StackAnswer, ClientError> {
        let action = validate_path_segment(action, "stack action")?;
        let path = format!("{}/{action}", stack_path(device, name)?);
        self.send_json(Method::POST, &path, NOTHING).await
    }

    pub async fn remove_stack(
        &self,
        device: &str,
        name: &str,
        volumes: bool,
    ) -> Result<StackAnswer, ClientError> {
        let path = format!("{}?volumes={volumes}", stack_path(device, name)?);
        self.send_json(Method::DELETE, &path, NOTHING).await
    }
}
