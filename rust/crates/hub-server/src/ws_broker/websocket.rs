//! JSON [`BrokerFrame`] wire envelope and framing limits exchanged with connected agents.

use std::fmt;
use std::time::Duration;

use labtether_protocol::{
    CommandRequestData, DeviceLogBatch, FileAnswer, FileRequest, HeartbeatData, StackReply,
    StackRequest,
};
use serde::{Deserialize, Serialize};

use super::CommandReply;

/// Bounded outbound frame queue depth per connected agent WebSocket.
pub const DEFAULT_OUTBOUND_CAPACITY: usize = 128;
/// Maximum serialized byte size accepted for one inbound JSON WebSocket frame.
pub const MAX_WS_FRAME_BYTES: usize = 512 * 1024;
/// Maximum time allowed for a newly accepted socket to send `register`.
pub const REGISTER_TIMEOUT: Duration = Duration::from_secs(10);
/// Write timeout applied to each outbound WebSocket frame.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// JSON wire envelope exchanged between the Hub broker and connected agents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrokerFrame {
    Register {
        asset_id: String,
        #[serde(default)]
        platform: String,
        #[serde(default)]
        capabilities: Vec<String>,
    },
    Registered {
        asset_id: String,
        session_id: u64,
        /// What this Hub takes beyond the first v3 protocol, such as
        /// [`LOGS_FEATURE`](labtether_protocol::LOGS_FEATURE).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
    },
    /// The device's own credential, sent once after it joined with an enrollment token.
    DeviceCredential {
        asset_id: String,
        credential: DeviceSecret,
    },
    Heartbeat {
        data: HeartbeatData,
    },
    Command {
        request_id: String,
        command: CommandRequestData,
    },
    Reply {
        request_id: String,
        reply: CommandReply,
    },
    /// Opens a shell or local serial console. Sent only to an agent that offers a terminal.
    TerminalStart {
        session_id: String,
        cols: i64,
        rows: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        serial_device: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        baud_rate: Option<u32>,
    },
    TerminalStarted {
        session_id: String,
    },
    TerminalChunk {
        session_id: String,
        /// Base64-encoded terminal bytes.
        data: String,
    },
    /// The person's app has taken this many more bytes of output.
    TerminalAck {
        session_id: String,
        bytes: u64,
    },
    TerminalResize {
        session_id: String,
        cols: i64,
        rows: i64,
    },
    /// Sends a serial BREAK signal to a hardware serial console session on the agent.
    TerminalBreak {
        session_id: String,
    },
    TerminalClose {
        session_id: String,
        #[serde(default)]
        reason: String,
    },
    FileRequest {
        request_id: String,
        request: FileRequest,
    },
    FileReply {
        request_id: String,
        answer: FileAnswer,
        /// More answers to the same request follow.
        #[serde(default)]
        more: bool,
    },
    StackRequest {
        request_id: String,
        request: StackRequest,
    },
    StackReply {
        request_id: String,
        reply: StackReply,
    },
    /// New lines of the device's system log. Nothing answers them.
    LogBatch {
        batch: DeviceLogBatch,
    },
    Error {
        message: String,
        /// Names a refusal, for example `device_exists`, so an installer can react to it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
}

impl BrokerFrame {
    /// An error without a code.
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
            code: None,
        }
    }
}

/// A device credential on its way to the device. `Debug` hides it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceSecret(pub String);

impl fmt::Debug for DeviceSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}
