//! Authenticated real-time control plane sub-router for connected agents,
//! correlated command dispatch, single-use remote-view tickets, and terminal
//! session status.

#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use labtether_hub_core::TokenRegistry;
use labtether_protocol::CommandRequestData;
use serde::{Deserialize, Serialize};

use crate::access;
use crate::audit_log::AuditLog;
pub use crate::http_util::ErrorBody;
use crate::http_util::{ApiError, no_store_json, read_json_body};

use crate::ws_broker::{
    AgentBroker, AgentSessionInfo, BrokerError, CommandReply, DEFAULT_TICKET_TTL, MAX_TICKET_TTL,
    RemoteViewProtocol, RemoteViewTicketStore, TerminalSessionBroker,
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
const MAX_ISSUED_FOR_BYTES: usize = 256;
const TERMINAL_STATUS_OK: &str = "ok";

/// Shared state backing [`realtime_router`].
#[derive(Clone)]
pub struct RealtimeApiState {
    api_tokens: Arc<TokenRegistry>,
    agents: Arc<AgentBroker>,
    terminals: Arc<TerminalSessionBroker>,
    tickets: Arc<RemoteViewTicketStore>,
    audit: AuditLog,
}

impl Default for RealtimeApiState {
    fn default() -> Self {
        Self {
            api_tokens: Arc::new(TokenRegistry::default()),
            agents: Arc::new(AgentBroker::default()),
            terminals: Arc::new(TerminalSessionBroker::default()),
            tickets: Arc::new(RemoteViewTicketStore::default()),
            audit: AuditLog::default(),
        }
    }
}

impl RealtimeApiState {
    /// Builds state from explicit shared registries and brokers.
    pub fn new(
        api_tokens: Arc<TokenRegistry>,
        agents: Arc<AgentBroker>,
        terminals: Arc<TerminalSessionBroker>,
        tickets: Arc<RemoteViewTicketStore>,
    ) -> Self {
        Self {
            api_tokens,
            agents,
            terminals,
            tickets,
            audit: AuditLog::default(),
        }
    }

    /// Writes commands to the Hub's shared audit log.
    pub fn with_audit(mut self, audit: AuditLog) -> Self {
        self.audit = audit;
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

    pub fn tickets(&self) -> &Arc<RemoteViewTicketStore> {
        &self.tickets
    }
}

/// Request body for `POST /api/v2/remote-view/tickets`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct IssueRemoteViewTicketRequest {
    pub asset_id: String,
    pub protocol: RemoteViewProtocol,
    pub target_port: u16,
    #[serde(default)]
    pub issued_for: String,
    #[serde(default)]
    pub ttl_seconds: Option<u64>,
}

/// Response returned once when a remote-view ticket is issued.
/// Its `Debug` output redacts `token`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRemoteViewTicketResponse {
    pub token: String,
    pub asset_id: String,
    pub protocol: RemoteViewProtocol,
    pub target_port: u16,
    pub expires_unix: i64,
}

impl fmt::Debug for IssueRemoteViewTicketResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssueRemoteViewTicketResponse")
            .field("token", &"[REDACTED]")
            .field("asset_id", &self.asset_id)
            .field("protocol", &self.protocol)
            .field("target_port", &self.target_port)
            .field("expires_unix", &self.expires_unix)
            .finish()
    }
}

/// Request body for `POST /api/v2/remote-view/tickets/redeem`.
/// Its `Debug` output redacts `token`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct RedeemRemoteViewTicketRequest {
    pub token: String,
}

impl fmt::Debug for RedeemRemoteViewTicketRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedeemRemoteViewTicketRequest")
            .field("token", &"[REDACTED]")
            .finish()
    }
}

/// Authorized session metadata returned when a remote-view ticket is redeemed once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedeemRemoteViewTicketResponse {
    pub asset_id: String,
    pub protocol: RemoteViewProtocol,
    pub target_port: u16,
    pub issued_for: String,
    pub expires_unix: i64,
}

/// Summary of an active terminal session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSessionStatus {
    pub session_id: String,
    pub asset_id: String,
    pub cols: i64,
    pub rows: i64,
}

/// Response returned by `GET /api/v2/terminal/sessions`.
///
/// `active_count` is `None` until `TerminalSessionBroker` exposes read access
/// to active sessions, so callers never mistake an unreadable broker for zero.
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
        .route("/api/v2/remote-view/tickets", post(issue_ticket))
        .route("/api/v2/remote-view/tickets/redeem", post(redeem_ticket))
        .route("/api/v2/terminal/sessions", get(list_terminal_sessions))
        .with_state(state)
}

async fn list_connected_agents(
    State(state): State<RealtimeApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AgentSessionInfo>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.agents.list_connected_agents()))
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
    let timeout = Duration::from_secs(req.timeout as u64);
    let (command, actor) = (audited_command(&req.command), access::actor());
    // A client that goes away must not keep the command out of the audit log.
    let work = tokio::spawn(async move {
        let answer = state.agents.dispatch_command(&asset_id, req, timeout).await;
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

async fn issue_ticket(
    State(state): State<RealtimeApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_bearer(&state, &headers)?;
    let req: IssueRemoteViewTicketRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    if req.issued_for.len() > MAX_ISSUED_FOR_BYTES {
        return Err(ApiError::bad_request(
            "issued_for exceeds maximum allowed length",
        ));
    }
    let ttl = match req.ttl_seconds {
        None => DEFAULT_TICKET_TTL,
        Some(0) => {
            return Err(ApiError::bad_request(
                "ttl_seconds must be greater than zero",
            ));
        }
        Some(secs) => {
            let duration = Duration::from_secs(secs);
            if duration > MAX_TICKET_TTL {
                return Err(ApiError::bad_request(format!(
                    "ttl_seconds must not exceed {}",
                    MAX_TICKET_TTL.as_secs()
                )));
            }
            duration
        }
    };
    let issued = state
        .tickets
        .issue(
            req.asset_id,
            req.protocol,
            req.target_port,
            req.issued_for,
            ttl,
        )
        .map_err(map_broker_error)?;
    let response = IssueRemoteViewTicketResponse {
        token: issued.token,
        asset_id: issued.asset_id,
        protocol: issued.protocol,
        target_port: issued.target_port,
        expires_unix: instant_to_unix_secs(issued.expires_at),
    };
    Ok(no_store_json(StatusCode::CREATED, response))
}

async fn redeem_ticket(
    State(state): State<RealtimeApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_bearer(&state, &headers)?;
    let req: RedeemRemoteViewTicketRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let ticket = state.tickets.redeem(&req.token).map_err(map_broker_error)?;
    let response = RedeemRemoteViewTicketResponse {
        asset_id: ticket.asset_id,
        protocol: ticket.protocol,
        target_port: ticket.target_port,
        issued_for: ticket.issued_for,
        expires_unix: instant_to_unix_secs(ticket.expires_at),
    };
    Ok(no_store_json(StatusCode::OK, response))
}

async fn list_terminal_sessions(
    State(state): State<RealtimeApiState>,
    headers: HeaderMap,
) -> Result<Json<TerminalSessionsResponse>, ApiError> {
    require_bearer(&state, &headers)?;
    let sessions: Vec<TerminalSessionStatus> = state
        .terminals
        .list_sessions()
        .into_iter()
        .map(|info| TerminalSessionStatus {
            session_id: info.session_id,
            asset_id: info.asset_id,
            cols: info.size.cols,
            rows: info.size.rows,
        })
        .collect();
    let active_count = Some(sessions.len());
    Ok(Json(TerminalSessionsResponse {
        status: TERMINAL_STATUS_OK.to_owned(),
        active_count,
        sessions,
    }))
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

fn instant_to_unix_secs(target: Instant) -> i64 {
    let remaining = target.saturating_duration_since(Instant::now());
    let remaining_secs = remaining
        .as_secs()
        .saturating_add(u64::from(remaining.subsec_nanos() > 0));
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    i64::try_from(now_unix.saturating_add(remaining_secs)).unwrap_or(i64::MAX)
}

fn require_bearer(state: &RealtimeApiState, headers: &HeaderMap) -> Result<(), ApiError> {
    crate::http_util::require_bearer(&state.api_tokens, headers)
}

fn map_broker_error(err: BrokerError) -> ApiError {
    let status = match err {
        BrokerError::InvalidAsset
        | BrokerError::InvalidSessionId
        | BrokerError::InvalidTimeout
        | BrokerError::InvalidTerminalSize
        | BrokerError::InvalidPayloadEncoding
        | BrokerError::InvalidTicketTtl
        | BrokerError::InvalidPort => StatusCode::BAD_REQUEST,
        BrokerError::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        BrokerError::SessionOwnershipMismatch { .. } => StatusCode::FORBIDDEN,
        BrokerError::InvalidOrExpiredTicket
        | BrokerError::AgentNotConnected(_)
        | BrokerError::AgentDisconnected(_)
        | BrokerError::SessionNotFound(_) => StatusCode::NOT_FOUND,
        BrokerError::DuplicateRequest(_)
        | BrokerError::DuplicateSession(_)
        | BrokerError::SessionClosed(_) => StatusCode::CONFLICT,
        BrokerError::TicketStoreFull | BrokerError::QueueFull => StatusCode::SERVICE_UNAVAILABLE,
        BrokerError::CommandTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
        BrokerError::RandomGenerationFailed
        | BrokerError::WebSocket(_)
        | BrokerError::Protocol(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError::new(status, err.to_string())
}
