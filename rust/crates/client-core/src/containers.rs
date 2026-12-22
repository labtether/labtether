//! One container of a Docker host: what it is, what it uses, and changing it.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

const PATH: &str = "api/v2/connectors/docker";

/// A container from `GET /api/v2/connectors/docker/{id}/containers/{container}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerDetailRecord {
    pub id: String,
    pub name: String,
    pub image: String,
    /// Docker's own word, such as `running` or `exited`.
    pub state: String,
    /// `healthy`, `unhealthy`, `starting`, or empty without a health check.
    pub health: String,
    pub exit_code: i64,
    /// Why Docker could not start it.
    pub error: String,
    pub started_at: String,
    pub finished_at: String,
    pub restart_count: i64,
    pub restart_policy: String,
    pub privileged: bool,
    pub ports: Vec<String>,
    pub mounts: Vec<MountRecord>,
    pub networks: Vec<NetworkRecord>,
    /// Names only. The values need a right of their own.
    pub environment: Vec<String>,
    pub stack: Option<String>,
    pub can_update: bool,
    pub can_remove: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MountRecord {
    /// A folder of the host or the name of a volume.
    pub source: String,
    pub target: String,
    pub read_only: bool,
    /// A volume that was given no name.
    pub unnamed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkRecord {
    pub name: String,
    pub address: String,
}

/// One variable with its value, which can be a password.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableRecord {
    pub name: String,
    pub value: String,
}

impl fmt::Debug for VariableRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VariableRecord")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageRecord {
    pub running: bool,
    /// 100 is one whole core.
    pub cpu_percent: f64,
    pub memory_bytes: u64,
    pub memory_limit_bytes: u64,
}

/// A container to create. Ports, volumes and environment are lines as [`crate::container_spec`]
/// reads them.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewContainer {
    pub name: String,
    pub image: String,
    pub ports: Vec<String>,
    pub volumes: Vec<String>,
    pub environment: Vec<String>,
    pub restart_policy: String,
    /// Empty for Docker's own network.
    pub network: String,
    /// Empty for the command of the image.
    pub command: String,
}

impl fmt::Debug for NewContainer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewContainer")
            .field("name", &self.name)
            .field("image", &self.image)
            .finish_non_exhaustive()
    }
}

/// A container that is being created or updated, or was a short while ago.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerChange {
    pub id: u64,
    pub connector_id: String,
    pub host_name: String,
    pub name: String,
    /// `create` or `update`.
    pub kind: String,
    /// What is happening now, such as `Pulling nginx:1.29, 2 of 7 layers`.
    pub step: String,
    /// `None` while it runs.
    pub ok: Option<bool>,
    /// How it ended, in a sentence.
    pub message: String,
    pub started_unix: i64,
    pub finished_unix: Option<i64>,
}

/// An image from `GET /api/v2/connectors/docker/{id}/images`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageRecord {
    pub id: String,
    pub connector_id: String,
    pub host_name: String,
    /// Empty for an image that a newer one took the name from.
    pub names: Vec<String>,
    pub size_bytes: i64,
    pub created_unix: i64,
    /// Names of the containers that were made from it.
    pub used_by: Vec<String>,
}

/// Images of all Docker hosts from `GET /api/v2/containers/images`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageList {
    pub images: Vec<ImageRecord>,
    /// Why a host has no images in the list, one sentence each.
    pub problems: Vec<String>,
}

/// One line of the output of a container.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLineRecord {
    /// Like `2026-11-02T10:00:00.123456789Z`.
    #[serde(rename = "t", default)]
    pub time: String,
    #[serde(rename = "l", default)]
    pub text: String,
    #[serde(rename = "e", default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

/// What the log socket sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LogMessage {
    Lines {
        /// Lines before these that were written faster than they could be sent.
        #[serde(default)]
        skipped: u64,
        lines: Vec<LogLineRecord>,
    },
    /// The container stopped, or the host went away.
    End { reason: String },
}

/// Longest tail that can be asked for.
pub const MAX_LOG_TAIL: u32 = 5_000;

/// Path of the log socket. `since_unix` leaves out what is older.
pub fn log_path(
    host: &str,
    container: &str,
    tail: u32,
    since_unix: Option<i64>,
) -> Result<String, ClientError> {
    let path = container_path(host, container)?;
    let since = since_unix.map_or_else(String::new, |since| format!("&since={since}"));
    Ok(format!("{path}/logs?tail={tail}{since}"))
}

fn container_path(host: &str, container: &str) -> Result<String, ClientError> {
    let host = validate_path_segment(host, "docker host id")?;
    let container = validate_path_segment(container, "container id")?;
    Ok(format!("{PATH}/{host}/containers/{container}"))
}

const NOTHING: Option<&()> = None;

impl HubClient {
    pub async fn container(
        &self,
        host: &str,
        container: &str,
    ) -> Result<ContainerDetailRecord, ClientError> {
        let path = container_path(host, container)?;
        self.send_json(Method::GET, &path, NOTHING).await
    }

    pub async fn container_usage(
        &self,
        host: &str,
        container: &str,
    ) -> Result<UsageRecord, ClientError> {
        let path = format!("{}/usage", container_path(host, container)?);
        self.send_json(Method::GET, &path, NOTHING).await
    }

    /// Reads the environment with its values.
    pub async fn container_environment(
        &self,
        host: &str,
        container: &str,
    ) -> Result<Vec<VariableRecord>, ClientError> {
        let path = format!("{}/environment", container_path(host, container)?);
        self.send_json(Method::GET, &path, NOTHING).await
    }

    /// Creates and starts a container. The answer can say that it is still running.
    pub async fn create_container(
        &self,
        host: &str,
        new: &NewContainer,
    ) -> Result<ContainerChange, ClientError> {
        let host = validate_path_segment(host, "docker host id")?;
        let path = format!("{PATH}/{host}/containers");
        self.send_json(Method::POST, &path, Some(new)).await
    }

    /// Fetches the newest image and puts the container on it.
    pub async fn update_container(
        &self,
        host: &str,
        container: &str,
    ) -> Result<ContainerChange, ClientError> {
        let path = format!("{}/update", container_path(host, container)?);
        self.send_json(Method::POST, &path, NOTHING).await
    }

    /// Stops and removes a container. Its volumes stay.
    pub async fn remove_container(&self, host: &str, container: &str) -> Result<(), ClientError> {
        let path = container_path(host, container)?;
        self.send_json(Method::DELETE, &path, NOTHING).await
    }

    pub async fn container_changes(&self) -> Result<Vec<ContainerChange>, ClientError> {
        let path = "api/v2/containers/changes";
        self.send_json(Method::GET, path, NOTHING).await
    }

    pub async fn images(&self) -> Result<ImageList, ClientError> {
        let path = "api/v2/containers/images";
        self.send_json(Method::GET, path, NOTHING).await
    }

    pub async fn remove_image(&self, host: &str, image: &str) -> Result<(), ClientError> {
        let host = validate_path_segment(host, "docker host id")?;
        let image = validate_path_segment(image, "image id")?;
        let path = format!("{PATH}/{host}/images/{image}");
        self.send_json(Method::DELETE, &path, NOTHING).await
    }

    /// Names of the networks that a container can join.
    pub async fn docker_networks(&self, host: &str) -> Result<Vec<String>, ClientError> {
        let host = validate_path_segment(host, "docker host id")?;
        let path = format!("{PATH}/{host}/networks");
        self.send_json(Method::GET, &path, NOTHING).await
    }
}
