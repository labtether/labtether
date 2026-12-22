//! Real-time WebSocket broker for agent sessions, command correlation, terminal PTY
//! channels, single-use remote-view tickets, and live Hub event fan-out.

mod agents;
mod events;
mod files;
mod remote_view;
mod terminal;
mod websocket;

use thiserror::Error;

pub use agents::{AgentBroker, AgentSessionInfo, CommandOutcome, CommandReply};
pub use events::{DEFAULT_EVENT_BUS_CAPACITY, HubEvent, RealtimeEventBus};
pub use files::{AskedFiles, NoFileAnswer};
pub use remote_view::{
    DEFAULT_MAX_TICKETS, DEFAULT_TICKET_TTL, IssuedRemoteViewTicket, MAX_TICKET_TTL,
    RemoteViewProtocol, RemoteViewTicket, RemoteViewTicketStore,
};
pub use terminal::{
    DEFAULT_TERMINAL_INPUT_CAPACITY, DEFAULT_TERMINAL_OUTPUT_CAPACITY, MAX_TERMINAL_CHUNK_BYTES,
    MAX_TERMINAL_DIMENSION, MIN_TERMINAL_DIMENSION, TerminalEvent, TerminalSessionBroker,
    TerminalSessionHandle, TerminalSessionInfo, TerminalSize,
};
pub use websocket::{
    BrokerFrame, DEFAULT_OUTBOUND_CAPACITY, DeviceSecret, MAX_WS_FRAME_BYTES, REGISTER_TIMEOUT,
    WRITE_TIMEOUT, accept_agent_websocket,
};

/// Errors returned by broker operations and WebSocket session handling.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum BrokerError {
    #[error("missing or invalid asset identifier")]
    InvalidAsset,
    #[error("missing or invalid session identifier")]
    InvalidSessionId,
    #[error("timeout must be greater than zero")]
    InvalidTimeout,
    #[error("terminal dimensions must be within 1..=1000")]
    InvalidTerminalSize,
    #[error("terminal payload exceeds maximum chunk size")]
    PayloadTooLarge,
    #[error("invalid base64 payload")]
    InvalidPayloadEncoding,
    #[error("remote-view ticket TTL must be positive and within the allowed maximum")]
    InvalidTicketTtl,
    #[error("remote-view target port must be greater than zero")]
    InvalidPort,
    #[error("remote-view ticket store is full")]
    TicketStoreFull,
    #[error("remote-view ticket is invalid, already used, or expired")]
    InvalidOrExpiredTicket,
    #[error("random token generation failed")]
    RandomGenerationFailed,
    #[error("agent {0} is not connected")]
    AgentNotConnected(String),
    #[error("agent {0} disconnected before replying")]
    AgentDisconnected(String),
    #[error("duplicate in-flight request {0}")]
    DuplicateRequest(String),
    #[error("command {request_id} to agent {asset_id} timed out")]
    CommandTimeout {
        asset_id: String,
        request_id: String,
    },
    #[error("terminal session {0} already exists")]
    DuplicateSession(String),
    #[error("terminal session {0} not found")]
    SessionNotFound(String),
    #[error("terminal session {session_id} does not belong to agent {asset_id}")]
    SessionOwnershipMismatch {
        session_id: String,
        asset_id: String,
    },
    #[error("terminal session {0} is closed")]
    SessionClosed(String),
    #[error("outbound queue is full")]
    QueueFull,
    #[error("websocket error: {0}")]
    WebSocket(String),
    #[error("protocol error: {0}")]
    Protocol(String),
}
