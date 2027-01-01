//! Authenticated real-time control plane sub-router for connected agents,
//! correlated command dispatch, and terminal session status.

mod terminals;
#[cfg(test)]
mod tests;

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use labtether_hub_core::TokenRegistry;
use labtether_protocol::CommandRequestData;
use serde::{Deserialize, Serialize};

use crate::access;
use crate::audit_log::AuditLog;
use crate::demo::device_data::DemoDeviceData;
use crate::devices::{Devices, commands::ANSWER_MARGIN};
pub use crate::http_util::ErrorBody;
use crate::http_util::{ApiError, read_json_body};
use crate::recordings::Recordings;

use crate::ws_broker::{
    AgentBroker, AgentSessionInfo, BrokerError, CommandReply, TerminalSessionBroker,
};

/// Default timeout applied to dispatched agent commands when omitted or zero.
pub const DEFAULT_COMMAND_TIMEOUT_SECS: u64 = 10;
/// Maximum allowed timeout for dispatched agent commands.
pub const MAX_COMMAND_TIMEOUT_SECS: u64 = 30;

const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_COMMAND_BYTES: usize = 4_096;
/// Longest name of a program copied into the audit log.
const MAX_AUDITED_CHARS: usize = 200;
const MAX_ID_BYTES: usize = 128;
const TERMINAL_STATUS_OK: &str = "ok";

/// Shared state backing [`realtime_router`].
#[derive(Clone)]
pub struct RealtimeApiState {
    api_tokens: Arc<TokenRegistry>,
    agents: Arc<AgentBroker>,
    terminals: Arc<TerminalSessionBroker>,
    audit: AuditLog,
    devices: Devices,
    /// `None` when the routes run on their own, as in a test.
    recordings: Option<Recordings>,
    demo: Arc<RwLock<Option<Arc<DemoDeviceData>>>>,
}

impl Default for RealtimeApiState {
    fn default() -> Self {
        Self {
            api_tokens: Arc::new(TokenRegistry::default()),
            agents: Arc::new(AgentBroker::default()),
            terminals: Arc::new(TerminalSessionBroker::default()),
            audit: AuditLog::default(),
            devices: Devices::default(),
            recordings: None,
            demo: Arc::default(),
        }
    }
}

impl RealtimeApiState {
    /// Builds state from explicit shared registries and brokers.
    pub fn new(
        api_tokens: Arc<TokenRegistry>,
        agents: Arc<AgentBroker>,
        terminals: Arc<TerminalSessionBroker>,
    ) -> Self {
        Self {
            api_tokens,
            agents,
            terminals,
            audit: AuditLog::default(),
            devices: Devices::default(),
            recordings: None,
            demo: Arc::default(),
        }
    }

    pub(crate) fn set_demo_data(&self, data: Arc<DemoDeviceData>) {
        *self.demo.write().unwrap_or_else(PoisonError::into_inner) = Some(data);
    }

    /// Writes commands to the Hub's shared audit log.
    pub fn with_audit(mut self, audit: AuditLog) -> Self {
        self.audit = audit;
        self
    }

    /// Knows the Hub's devices, which a terminal is opened on.
    pub fn with_devices(mut self, devices: Devices) -> Self {
        self.devices = devices;
        self
    }

    /// Says whether a new terminal is recorded.
    pub fn with_recordings(mut self, recordings: Recordings) -> Self {
        self.recordings = Some(recordings);
        self
    }

    /// Builds fresh in-memory brokers allowing `api_token` when non-empty.
    pub fn with_token(api_token: &str) -> Self {
        let state = Self::default();
        if !api_token.is_empty() {
            state.allow_token(api_token);
        }
        state
    }

    pub fn allow_token(&self, token: &str) {
        self.api_tokens.allow(token);
    }

    pub fn revoke_token(&self, token: &str) {
        self.api_tokens.revoke(token);
    }

    pub fn api_tokens(&self) -> &Arc<TokenRegistry> {
        &self.api_tokens
    }

    pub fn agents(&self) -> &Arc<AgentBroker> {
        &self.agents
    }

    pub fn terminals(&self) -> &Arc<TerminalSessionBroker> {
        &self.terminals
    }

    pub(crate) fn audit(&self) -> &AuditLog {
        &self.audit
    }

    pub(crate) fn recordings(&self) -> Option<&Recordings> {
        self.recordings.as_ref()
    }
}

/// Summary of an active terminal session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSessionStatus {
    pub session_id: String,
    pub asset_id: String,
    pub cols: i64,
    pub rows: i64,
    /// Whether the Hub keeps what the person sees. The app must say so.
    #[serde(default)]
    pub recorded: bool,
}

/// Response returned by `GET /api/v2/terminal/sessions`.
/// It holds only the caller's own terminals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSessionsResponse {
    pub status: String,
    pub active_count: Option<usize>,
    pub sessions: Vec<TerminalSessionStatus>,
}

/// Returns an authenticated Axum [`Router`] for `/api/v2` real-time endpoints.
pub fn realtime_router(state: RealtimeApiState) -> Router {
    Router::new()
        .route("/api/v2/agents/connected", get(list_connected_agents))
        .route("/api/v2/agents/{asset_id}/command", post(dispatch_command))
        .route(
            "/api/v2/terminal/sessions",
            get(terminals::list).post(terminals::open),
        )
        .route(
            "/api/v2/terminal/{session_id}/break",
            post(terminals::send_break),
        )
        .with_state(state)
}

async fn list_connected_agents(
    State(state): State<RealtimeApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AgentSessionInfo>>, ApiError> {
    require_bearer(&state, &headers)?;
    let mut connected = state.agents.list_connected_agents();
    if let Some(demo) = state
        .demo
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        connected.extend(demo.connected_agents());
    }
    Ok(Json(connected))
}

async fn dispatch_command(
    State(state): State<RealtimeApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<CommandReply>, ApiError> {
    require_bearer(&state, &headers)?;
    let mut req: CommandRequestData = read_json_body(body, MAX_REQUEST_BYTES).await?;
    validate_command_request(&mut req)?;
    let timeout = Duration::from_secs(req.timeout as u64) + ANSWER_MARGIN;
    let (command, actor) = (audited_command(&req.command), access::actor());
    // A client that goes away must not keep the command out of the audit log.
    let work = tokio::spawn(async move {
        let agents = &state.agents;
        let answer = agents.dispatch_command(&asset_id, req, timeout).await;
        let outcome = match &answer {
            Ok(reply) if reply.status == "ok" => "succeeded",
            Ok(reply) if reply.status == "rejected" => "refused",
            Ok(_) => "failed",
            Err(BrokerError::CommandTimeout { .. }) => "no answer",
            Err(_) => "not sent",
        };
        let audit = &state.audit;
        audit
            .record_for(&actor, "device.command", &asset_id, outcome, &command)
            .await;
        answer
    });
    let answer = work
        .await
        .map_err(|_| ApiError::internal("The Hub could not run this command."))?;
    answer.map(Json).map_err(map_broker_error)
}

/// The program that a command starts, without variables and arguments, which can hold
/// passwords. The agent's own commands have their arguments after a colon.
fn audited_command(command: &str) -> String {
    let mut words = command.split_whitespace();
    let program = words.find(|word| !word.contains('=')).unwrap_or_default();
    let program = match program.split_once(':') {
        Some((name, _)) if name.starts_with("sysop.") => name,
        _ => program,
    };
    let printable = program.chars().filter(|c| !c.is_control());
    printable.take(MAX_AUDITED_CHARS).collect()
}

fn validate_command_request(req: &mut CommandRequestData) -> Result<(), ApiError> {
    if req.command.trim().is_empty() {
        return Err(ApiError::bad_request("command must not be empty"));
    }
    if req.command.len() > MAX_COMMAND_BYTES {
        return Err(ApiError::bad_request(
            "command exceeds maximum allowed length",
        ));
    }
    if req.command_id.len() > MAX_ID_BYTES
        || req.job_id.len() > MAX_ID_BYTES
        || req.session_id.len() > MAX_ID_BYTES
    {
        return Err(ApiError::bad_request(
            "command identifiers exceed maximum allowed length",
        ));
    }
    let timeout_secs = if req.timeout == 0 {
        DEFAULT_COMMAND_TIMEOUT_SECS
    } else if req.timeout < 0 || req.timeout > MAX_COMMAND_TIMEOUT_SECS as i64 {
        return Err(ApiError::bad_request(format!(
            "timeout must be between 1 and {MAX_COMMAND_TIMEOUT_SECS} seconds"
        )));
    } else {
        req.timeout as u64
    };
    req.timeout = timeout_secs as i64;
    Ok(())
}

fn require_bearer(state: &RealtimeApiState, headers: &HeaderMap) -> Result<(), ApiError> {
    crate::http_util::require_bearer(&state.api_tokens, headers)
}

pub(crate) fn map_broker_error(err: BrokerError) -> ApiError {
    let status = match err {
        BrokerError::InvalidAsset
        | BrokerError::InvalidSessionId
        | BrokerError::InvalidTimeout
        | BrokerError::InvalidTerminalSize
        | BrokerError::InvalidPayloadEncoding => StatusCode::BAD_REQUEST,
        BrokerError::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        BrokerError::SessionOwnershipMismatch { .. } => StatusCode::FORBIDDEN,
        BrokerError::AgentNotConnected(_)
        | BrokerError::AgentDisconnected(_)
        | BrokerError::SessionNotFound(_) => StatusCode::NOT_FOUND,
        BrokerError::DuplicateRequest(_)
        | BrokerError::DuplicateSession(_)
        | BrokerError::SessionClosed(_) => StatusCode::CONFLICT,
        BrokerError::QueueFull => StatusCode::SERVICE_UNAVAILABLE,
        BrokerError::CommandTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
        BrokerError::WebSocket(_) | BrokerError::Protocol(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError::new(status, err.to_string())
}
