//! v3 mutation, security-posture, and real-time Hub API client methods for [`HubClient`].

#[cfg(test)]
mod tests;

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::{ContainerSummary, validate_path_segment};
use crate::{ClientError, HubClient};

/// Security posture snapshot returned by `GET /api/v2/security/posture`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityPostureDto {
    pub pq_tls_enabled: bool,
    pub strict_pq_enforced: bool,
    pub key_exchange_group: String,
    pub at_rest_cipher: String,
}

/// Snapshot of a connected agent session returned by `GET /api/v2/agents/connected`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectedAgentDto {
    pub asset_id: String,
    pub session_id: u64,
    pub platform: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Request payload for `POST /api/v2/agents/{asset_id}/command`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommandPayload {
    pub command: String,
    pub timeout: i64,
}

/// Command result returned by `POST /api/v2/agents/{asset_id}/command`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommandResultDto {
    pub status: String,
    pub output: String,
    #[serde(default)]
    pub exit_code: Option<i64>,
}

/// Request payload for `POST /api/v2/assets/{asset_id}/power`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerActionRequestDto {
    pub action: String,
    pub reason: String,
    #[serde(default)]
    pub mac_address: Option<String>,
    #[serde(default)]
    pub force: bool,
}

/// Response returned by `POST /api/v2/assets/{asset_id}/power`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerActionResponseDto {
    /// The v3 Hub calls it `request_id`.
    #[serde(alias = "request_id")]
    pub id: String,
    pub asset_id: String,
    pub action: String,
    pub status: String,
}

/// Request payload for `POST /api/v2/remote-view/tickets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteViewTicketRequestDto {
    pub asset_id: String,
    pub protocol: String,
    pub target_port: u16,
    #[serde(default)]
    pub issued_for: String,
    #[serde(default)]
    pub ttl_seconds: Option<u64>,
}

/// Single-use ticket returned by `POST /api/v2/remote-view/tickets`.
///
/// Its [`fmt::Debug`] implementation redacts `token`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteViewTicketDto {
    pub token: String,
    pub asset_id: String,
    pub protocol: String,
    pub target_port: u16,
    pub expires_unix: i64,
    /// The Hub keeps what is on the screen.
    #[serde(default)]
    pub recorded: bool,
}

impl fmt::Debug for RemoteViewTicketDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteViewTicketDto")
            .field("token", &"[REDACTED]")
            .field("asset_id", &self.asset_id)
            .field("protocol", &self.protocol)
            .field("target_port", &self.target_port)
            .field("expires_unix", &self.expires_unix)
            .field("recorded", &self.recorded)
            .finish()
    }
}

/// Response returned by `POST /api/v2/connectors/docker/{connector_id}/containers/{container_id}/{action}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerContainerActionDto {
    pub connector_id: String,
    pub container_id: String,
    pub action: String,
    pub status: String,
}

/// Request payload for `POST /api/v2/groups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateGroupPayload {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// Request payload for `POST /api/v2/alerts/silences`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAlertSilencePayload {
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub rule_id: Option<String>,
    pub reason: String,
    pub duration_seconds: u64,
}

impl HubClient {
    /// Fetches the Hub's active TLS and at-rest encryption posture.
    pub async fn get_security_posture(&self) -> Result<SecurityPostureDto, ClientError> {
        self.send_json(Method::GET, "api/v2/security/posture", Option::<&()>::None)
            .await
    }

    /// Lists containers known to the Hub.
    pub async fn list_containers(&self) -> Result<Vec<ContainerSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/containers", Option::<&()>::None)
            .await
    }

    /// Lists agents with an active real-time Hub session.
    pub async fn list_connected_agents(&self) -> Result<Vec<ConnectedAgentDto>, ClientError> {
        self.send_json(Method::GET, "api/v2/agents/connected", Option::<&()>::None)
            .await
    }

    /// Dispatches a command to a connected agent identified by `asset_id`.
    pub async fn dispatch_agent_command(
        &self,
        asset_id: &str,
        payload: &AgentCommandPayload,
    ) -> Result<AgentCommandResultDto, ClientError> {
        let asset_id = validate_path_segment(asset_id, "asset id")?;
        self.send_json(
            Method::POST,
            &format!("api/v2/agents/{asset_id}/command"),
            Some(payload),
        )
        .await
    }

    /// Triggers a power action on the asset identified by `asset_id`.
    pub async fn trigger_power_action(
        &self,
        asset_id: &str,
        payload: &PowerActionRequestDto,
    ) -> Result<PowerActionResponseDto, ClientError> {
        let asset_id = validate_path_segment(asset_id, "asset id")?;
        self.send_json(
            Method::POST,
            &format!("api/v2/assets/{asset_id}/power"),
            Some(payload),
        )
        .await
    }

    /// Issues a single-use remote-view ticket for the requested target.
    pub async fn issue_remote_view_ticket(
        &self,
        payload: &RemoteViewTicketRequestDto,
    ) -> Result<RemoteViewTicketDto, ClientError> {
        self.send_json(Method::POST, "api/v2/remote-view/tickets", Some(payload))
            .await
    }

    /// Runs a container lifecycle action through a configured Docker connector.
    pub async fn docker_container_action(
        &self,
        connector_id: &str,
        container_id: &str,
        action: &str,
    ) -> Result<DockerContainerActionDto, ClientError> {
        let connector_id = validate_path_segment(connector_id, "connector id")?;
        let container_id = validate_path_segment(container_id, "container id")?;
        let action = validate_path_segment(action, "container action")?;
        self.send_json(
            Method::POST,
            &format!("api/v2/connectors/docker/{connector_id}/containers/{container_id}/{action}"),
            Option::<&()>::None,
        )
        .await
    }

    /// Creates a new asset group on the Hub.
    pub async fn create_group(
        &self,
        payload: &CreateGroupPayload,
    ) -> Result<serde_json::Value, ClientError> {
        self.send_json(Method::POST, "api/v2/groups", Some(payload))
            .await
    }

    /// Creates an alert silence on the Hub.
    pub async fn create_alert_silence(
        &self,
        payload: &CreateAlertSilencePayload,
    ) -> Result<serde_json::Value, ClientError> {
        self.send_json(Method::POST, "api/v2/alerts/silences", Some(payload))
            .await
    }

    /// Downloads the Hub backup JSON export payload.
    pub async fn export_backup_json(&self) -> Result<serde_json::Value, ClientError> {
        self.send_json(Method::GET, "api/v2/backup/export", Option::<&()>::None)
            .await
    }
}
