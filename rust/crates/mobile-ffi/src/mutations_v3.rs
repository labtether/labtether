//! Extended UniFFI operations exposing v3 security posture, connected agents,
//! containers, power actions, agent commands, and remote-view tickets.

use std::fmt;

use crate::MobileError;
use crate::models::MobileContainer;
use crate::runtime::{parse_spki_pin, shared_runtime};
use labtether_client_core::HubClient;
use labtether_client_core::endpoints::validate_path_segment;
use labtether_client_core::v3_mutations::{
    AgentCommandPayload, AgentCommandResultDto, ConnectedAgentDto, DockerContainerActionDto,
    PowerActionRequestDto, PowerActionResponseDto, RemoteViewTicketDto, RemoteViewTicketRequestDto,
    SecurityPostureDto,
};

const MAX_COMMAND_TIMEOUT_SECS: i64 = 30;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileSecurityPosture {
    pub pq_tls_enabled: bool,
    pub strict_pq_enforced: bool,
    pub key_exchange_group: String,
    pub at_rest_cipher: String,
}

impl From<SecurityPostureDto> for MobileSecurityPosture {
    fn from(value: SecurityPostureDto) -> Self {
        Self {
            pq_tls_enabled: value.pq_tls_enabled,
            strict_pq_enforced: value.strict_pq_enforced,
            key_exchange_group: value.key_exchange_group,
            at_rest_cipher: value.at_rest_cipher,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileConnectedAgent {
    pub asset_id: String,
    pub session_id: u64,
    pub platform: String,
    pub capabilities: Vec<String>,
}

impl From<ConnectedAgentDto> for MobileConnectedAgent {
    fn from(value: ConnectedAgentDto) -> Self {
        Self {
            asset_id: value.asset_id,
            session_id: value.session_id,
            platform: value.platform,
            capabilities: value.capabilities,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileCommandResult {
    pub status: String,
    pub output: String,
    pub exit_code: Option<i64>,
}

impl From<AgentCommandResultDto> for MobileCommandResult {
    fn from(value: AgentCommandResultDto) -> Self {
        Self {
            status: value.status,
            output: value.output,
            exit_code: value.exit_code,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobilePowerResult {
    pub id: String,
    pub asset_id: String,
    pub action: String,
    pub status: String,
}

impl From<PowerActionResponseDto> for MobilePowerResult {
    fn from(value: PowerActionResponseDto) -> Self {
        Self {
            id: value.id,
            asset_id: value.asset_id,
            action: value.action,
            status: value.status,
        }
    }
}

#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileRemoteViewTicket {
    pub token: String,
    pub asset_id: String,
    pub protocol: String,
    pub target_port: u16,
    pub expires_unix: i64,
}

impl fmt::Debug for MobileRemoteViewTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MobileRemoteViewTicket")
            .field("token", &"[REDACTED]")
            .field("asset_id", &self.asset_id)
            .field("protocol", &self.protocol)
            .field("target_port", &self.target_port)
            .field("expires_unix", &self.expires_unix)
            .finish()
    }
}

impl From<RemoteViewTicketDto> for MobileRemoteViewTicket {
    fn from(value: RemoteViewTicketDto) -> Self {
        Self {
            token: value.token,
            asset_id: value.asset_id,
            protocol: value.protocol,
            target_port: value.target_port,
            expires_unix: value.expires_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileContainerActionResult {
    pub connector_id: String,
    pub container_id: String,
    pub action: String,
    pub status: String,
}

impl From<DockerContainerActionDto> for MobileContainerActionResult {
    fn from(value: DockerContainerActionDto) -> Self {
        Self {
            connector_id: value.connector_id,
            container_id: value.container_id,
            action: value.action,
            status: value.status,
        }
    }
}

fn build_ops(inner: HubClient) -> Result<MobileV3Ops, MobileError> {
    let _ = shared_runtime()?;
    Ok(MobileV3Ops { inner })
}

fn validate_command(command: &str, timeout_secs: i64) -> Result<(), MobileError> {
    if command.trim().is_empty() {
        return Err(MobileError::Hub("command is required".to_owned()));
    }
    if !(0..=MAX_COMMAND_TIMEOUT_SECS).contains(&timeout_secs) {
        return Err(MobileError::Hub(format!(
            "command timeout must be between 0 and {MAX_COMMAND_TIMEOUT_SECS} seconds"
        )));
    }
    Ok(())
}

fn normalize_power_action(action: &str) -> Result<String, MobileError> {
    let normalized = action.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "reboot" | "shutdown" | "wake_on_lan" => Ok(normalized),
        _ => Err(MobileError::Hub(
            "power action must be reboot, shutdown, or wake_on_lan".to_owned(),
        )),
    }
}

fn validate_target_port(target_port: u16) -> Result<(), MobileError> {
    if target_port == 0 {
        return Err(MobileError::Hub(
            "remote view target port must be between 1 and 65535".to_owned(),
        ));
    }
    Ok(())
}

fn normalize_container_action(action: &str) -> Result<String, MobileError> {
    let normalized = action.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "start" | "stop" | "restart" => Ok(normalized),
        _ => Err(MobileError::Hub(
            "container action must be start, stop, or restart".to_owned(),
        )),
    }
}

#[derive(uniffi::Object)]
pub struct MobileV3Ops {
    inner: HubClient,
}

#[uniffi::export]
impl MobileV3Ops {
    #[uniffi::constructor]
    pub fn new(base_url: String, token: Option<String>) -> Result<Self, MobileError> {
        let inner = HubClient::new(&base_url, token)?;
        build_ops(inner)
    }

    #[uniffi::constructor]
    pub fn new_with_strict_pq(
        base_url: String,
        token: Option<String>,
        strict_pq: bool,
    ) -> Result<Self, MobileError> {
        let inner = HubClient::new_with_strict_pq(&base_url, token, strict_pq)?;
        build_ops(inner)
    }

    #[uniffi::constructor]
    pub fn with_ca_pem(
        base_url: String,
        token: Option<String>,
        ca_pem: Vec<u8>,
        strict_pq: bool,
    ) -> Result<Self, MobileError> {
        let inner = HubClient::with_ca_pem(&base_url, token, &ca_pem, strict_pq)?;
        build_ops(inner)
    }

    #[uniffi::constructor]
    pub fn with_spki_pin(
        base_url: String,
        token: Option<String>,
        spki_sha256: Vec<u8>,
        strict_pq: bool,
    ) -> Result<Self, MobileError> {
        let pin = parse_spki_pin(&spki_sha256)?;
        let inner = HubClient::with_spki_pin(&base_url, token, pin, strict_pq)?;
        build_ops(inner)
    }

    pub fn security_posture(&self) -> Result<MobileSecurityPosture, MobileError> {
        let posture = shared_runtime()?.block_on(self.inner.get_security_posture())?;
        Ok(MobileSecurityPosture::from(posture))
    }

    pub fn list_containers(&self) -> Result<Vec<MobileContainer>, MobileError> {
        let containers = shared_runtime()?.block_on(self.inner.list_containers())?;
        Ok(containers.into_iter().map(MobileContainer::from).collect())
    }

    pub fn list_connected_agents(&self) -> Result<Vec<MobileConnectedAgent>, MobileError> {
        let agents = shared_runtime()?.block_on(self.inner.list_connected_agents())?;
        Ok(agents.into_iter().map(MobileConnectedAgent::from).collect())
    }

    pub fn dispatch_command(
        &self,
        asset_id: String,
        command: String,
        timeout_secs: i64,
    ) -> Result<MobileCommandResult, MobileError> {
        let asset_id = validate_path_segment(&asset_id, "asset id")?;
        validate_command(&command, timeout_secs)?;
        let payload = AgentCommandPayload {
            command,
            timeout: timeout_secs,
        };
        let result =
            shared_runtime()?.block_on(self.inner.dispatch_agent_command(asset_id, &payload))?;
        Ok(MobileCommandResult::from(result))
    }

    pub fn trigger_power(
        &self,
        asset_id: String,
        action: String,
        reason: String,
        mac_address: Option<String>,
        force: bool,
    ) -> Result<MobilePowerResult, MobileError> {
        let asset_id = validate_path_segment(&asset_id, "asset id")?;
        let action = normalize_power_action(&action)?;
        let payload = PowerActionRequestDto {
            action,
            reason,
            mac_address,
            force,
        };
        let result =
            shared_runtime()?.block_on(self.inner.trigger_power_action(asset_id, &payload))?;
        Ok(MobilePowerResult::from(result))
    }

    pub fn issue_remote_view_ticket(
        &self,
        asset_id: String,
        protocol: String,
        target_port: u16,
        issued_for: String,
        ttl_seconds: Option<u64>,
    ) -> Result<MobileRemoteViewTicket, MobileError> {
        let asset_id = validate_path_segment(&asset_id, "asset id")?;
        validate_target_port(target_port)?;
        let payload = RemoteViewTicketRequestDto {
            asset_id: asset_id.to_owned(),
            protocol,
            target_port,
            issued_for,
            ttl_seconds,
        };
        let ticket = shared_runtime()?.block_on(self.inner.issue_remote_view_ticket(&payload))?;
        Ok(MobileRemoteViewTicket::from(ticket))
    }

    pub fn container_action(
        &self,
        connector_id: String,
        container_id: String,
        action: String,
    ) -> Result<MobileContainerActionResult, MobileError> {
        let connector_id = validate_path_segment(&connector_id, "connector id")?;
        let container_id = validate_path_segment(&container_id, "container id")?;
        let action = normalize_container_action(&action)?;
        let result = shared_runtime()?.block_on(self.inner.docker_container_action(
            connector_id,
            container_id,
            &action,
        ))?;
        Ok(MobileContainerActionResult::from(result))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MobileRemoteViewTicket, MobileV3Ops, normalize_container_action, normalize_power_action,
    };
    use crate::MobileError;

    fn test_ops() -> MobileV3Ops {
        MobileV3Ops::new("https://hub.example.test".to_owned(), None)
            .expect("valid https url constructs ops client")
    }

    /// Risk: dispatching blank commands, out-of-range timeouts, invalid power/container
    /// actions, port 0 tickets, or traversal IDs lets iOS send malformed requests to the Hub.
    #[test]
    fn operations_reject_invalid_inputs_locally() {
        let ops = test_ops();

        assert!(matches!(
            ops.dispatch_command("../escape".into(), "uptime".into(), 10),
            Err(MobileError::InvalidUrl(_))
        ));
        for bad_cmd in ["", "   \t\n  "] {
            assert!(matches!(
                ops.dispatch_command("node-01".into(), bad_cmd.into(), 10),
                Err(MobileError::Hub(_))
            ));
        }
        for bad_timeout in [-1, 31, 120] {
            assert!(matches!(
                ops.dispatch_command("node-01".into(), "uptime".into(), bad_timeout),
                Err(MobileError::Hub(_))
            ));
        }

        assert!(matches!(
            ops.trigger_power("a/b".into(), "reboot".into(), "patch".into(), None, false),
            Err(MobileError::InvalidUrl(_))
        ));
        assert!(matches!(
            ops.trigger_power(
                "node-01".into(),
                "hibernate".into(),
                "patch".into(),
                None,
                false
            ),
            Err(MobileError::Hub(_))
        ));
        for (raw, expected) in [
            (" Reboot ", "reboot"),
            ("SHUTDOWN", "shutdown"),
            ("wake_on_lan", "wake_on_lan"),
        ] {
            assert_eq!(normalize_power_action(raw).unwrap(), expected);
        }

        assert!(matches!(
            ops.issue_remote_view_ticket("../node".into(), "vnc".into(), 5900, "demo".into(), None),
            Err(MobileError::InvalidUrl(_))
        ));
        assert!(matches!(
            ops.issue_remote_view_ticket("node-01".into(), "vnc".into(), 0, "demo".into(), None),
            Err(MobileError::Hub(_))
        ));

        for (conn, ctr) in [("../conn", "ctr-01"), ("docker-01", "a\\b")] {
            assert!(matches!(
                ops.container_action(conn.into(), ctr.into(), "restart".into()),
                Err(MobileError::InvalidUrl(_))
            ));
        }
        assert!(matches!(
            ops.container_action("docker-01".into(), "ctr-01".into(), "delete".into()),
            Err(MobileError::Hub(_))
        ));
        for (raw, expected) in [
            (" Start ", "start"),
            ("STOP", "stop"),
            ("restart", "restart"),
        ] {
            assert_eq!(normalize_container_action(raw).unwrap(), expected);
        }
    }

    /// Risk: logging a `MobileRemoteViewTicket` with `Debug` must not leak its single-use token.
    #[test]
    fn remote_view_ticket_debug_redacts_token() {
        let ticket = MobileRemoteViewTicket {
            token: "opaque-ticket-value".into(),
            asset_id: "node-01".into(),
            protocol: "vnc".into(),
            target_port: 5900,
            expires_unix: 1_700_000_060,
        };
        let rendered = format!("{ticket:?}");
        assert!(!rendered.contains("opaque-ticket-value"));
        for expected in ["[REDACTED]", "node-01", "vnc", "5900", "1700000060"] {
            assert!(rendered.contains(expected), "missing {expected} in Debug");
        }
    }
}
