//! WebSocket accept loop exchanging JSON [`BrokerFrame`] messages with connected agents.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use data_encoding::BASE64;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use labtether_protocol::{CommandRequestData, FileAnswer, FileRequest, HeartbeatData};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::{
    AgentBroker, AgentSessionInfo, BrokerError, CommandReply, HubEvent, MAX_TERMINAL_CHUNK_BYTES,
    TerminalSessionBroker,
};

/// Bounded outbound frame queue depth per connected agent WebSocket.
pub const DEFAULT_OUTBOUND_CAPACITY: usize = 128;
/// Maximum serialized byte size accepted for one inbound JSON WebSocket frame.
pub const MAX_WS_FRAME_BYTES: usize = 256 * 1024;
/// Maximum time allowed for a newly accepted socket to send `register`.
pub const REGISTER_TIMEOUT: Duration = Duration::from_secs(10);
/// Write timeout applied to each outbound WebSocket frame.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

const WRITER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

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
    TerminalChunk {
        session_id: String,
        /// Base64-encoded terminal bytes.
        data: String,
    },
    TerminalResize {
        session_id: String,
        cols: i64,
        rows: i64,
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

/// Accepts an agent WebSocket stream over `tokio_tungstenite::accept_async` and drives
/// JSON [`BrokerFrame`] registration, heartbeats, correlated command replies, and terminal chunks.
///
/// The session is always unregistered on return or task cancellation without disturbing a newer
/// replacement socket for the same asset ID.
pub async fn accept_agent_websocket<S>(
    stream: S,
    agents: Arc<AgentBroker>,
    terminals: Arc<TerminalSessionBroker>,
) -> Result<AgentSessionInfo, BrokerError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let socket = tokio_tungstenite::accept_async(stream)
        .await
        .map_err(|err| BrokerError::WebSocket(err.to_string()))?;
    let (mut sink, mut reader) = socket.split();

    let (asset_id, platform, capabilities) = match await_registration(&mut reader).await {
        Ok(reg) => reg,
        Err(err) => {
            let _ = write_frame(&mut sink, &BrokerFrame::error(err.to_string())).await;
            let _ = sink.close().await;
            return Err(err);
        }
    };

    let (outbound_tx, outbound_rx) = mpsc::channel(DEFAULT_OUTBOUND_CAPACITY);
    let outbound_weak = outbound_tx.downgrade();
    let session = match agents.register_session(asset_id, platform, capabilities, outbound_tx) {
        Ok(session) => session,
        Err(err) => {
            let _ = write_frame(&mut sink, &BrokerFrame::error(err.to_string())).await;
            let _ = sink.close().await;
            return Err(err);
        }
    };

    let mut guard = SessionGuard::new(
        Arc::clone(&agents),
        session.asset_id.clone(),
        session.session_id,
        tokio::spawn(writer_loop(sink, outbound_rx)),
    );

    let Some(initial_tx) = outbound_weak.upgrade() else {
        return Err(BrokerError::AgentDisconnected(session.asset_id));
    };
    if initial_tx
        .try_send(BrokerFrame::Registered {
            asset_id: session.asset_id.clone(),
            session_id: session.session_id,
        })
        .is_err()
    {
        return Err(BrokerError::AgentDisconnected(session.asset_id));
    }
    drop(initial_tx);

    loop {
        let next = tokio::select! {
            frame = reader.next() => frame,
            _ = guard.wait_writer_exit() => break,
        };

        let Some(Ok(message)) = next else {
            break;
        };

        match message {
            WsMessage::Text(text) => {
                let frame = match decode_frame(text.as_str()) {
                    Ok(frame) => frame,
                    Err(err) => {
                        send_nonblocking_error(&outbound_weak, err.to_string());
                        continue;
                    }
                };
                handle_client_frame(frame, &session, &agents, &terminals, &outbound_weak);
            }
            WsMessage::Binary(_) => {
                send_nonblocking_error(
                    &outbound_weak,
                    "binary frames are not supported; send JSON text".to_owned(),
                );
            }
            WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => {}
            WsMessage::Close(_) => break,
        }
    }

    guard.shutdown().await;
    Ok(session)
}

async fn await_registration<S>(
    reader: &mut SplitStream<WebSocketStream<S>>,
) -> Result<(String, String, Vec<String>), BrokerError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = tokio::time::Instant::now() + REGISTER_TIMEOUT;
    loop {
        let next = tokio::time::timeout_at(deadline, reader.next())
            .await
            .map_err(|_| BrokerError::Protocol("registration timed out".to_owned()))?;
        let Some(result) = next else {
            return Err(BrokerError::Protocol(
                "socket closed before registration".to_owned(),
            ));
        };
        let message = result.map_err(|err| BrokerError::WebSocket(err.to_string()))?;
        match message {
            WsMessage::Text(text) => match decode_frame(text.as_str())? {
                BrokerFrame::Register {
                    asset_id,
                    platform,
                    capabilities,
                } => return Ok((asset_id, platform, capabilities)),
                _ => {
                    return Err(BrokerError::Protocol(
                        "first frame must be register".to_owned(),
                    ));
                }
            },
            WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => continue,
            WsMessage::Close(_) => {
                return Err(BrokerError::Protocol(
                    "socket closed before registration".to_owned(),
                ));
            }
            WsMessage::Binary(_) => {
                return Err(BrokerError::Protocol(
                    "first frame must be JSON text register".to_owned(),
                ));
            }
        }
    }
}

fn handle_client_frame(
    frame: BrokerFrame,
    session: &AgentSessionInfo,
    agents: &AgentBroker,
    terminals: &TerminalSessionBroker,
    outbound_weak: &mpsc::WeakSender<BrokerFrame>,
) {
    match frame {
        BrokerFrame::Heartbeat { mut data } => {
            // Always bind inbound heartbeats to the registered session asset ID.
            data.asset_id = session.asset_id.clone();
            agents.events().publish(HubEvent::HeartbeatReceived {
                asset_id: session.asset_id.clone(),
                heartbeat: data,
            });
        }
        BrokerFrame::Reply { request_id, reply } => {
            agents.resolve_reply_for_session(
                &session.asset_id,
                session.session_id,
                &request_id,
                reply,
            );
        }
        BrokerFrame::FileReply {
            request_id,
            answer,
            more,
        } => agents.file_answer(session.session_id, &request_id, answer, more),
        BrokerFrame::TerminalChunk { session_id, data } => {
            let bytes = match decode_terminal_chunk(&data) {
                Ok(bytes) => bytes,
                Err(err) => {
                    send_nonblocking_error(outbound_weak, err.to_string());
                    return;
                }
            };
            if let Err(err) =
                terminals.broadcast_output_for_asset(&session.asset_id, &session_id, bytes)
            {
                send_nonblocking_error(outbound_weak, err.to_string());
            }
        }
        BrokerFrame::TerminalResize {
            session_id,
            cols,
            rows,
        } => {
            if let Err(err) = terminals.resize_for_asset(&session.asset_id, &session_id, cols, rows)
            {
                send_nonblocking_error(outbound_weak, err.to_string());
            }
        }
        BrokerFrame::TerminalClose { session_id, reason } => {
            if let Err(err) =
                terminals.close_session_for_asset(&session.asset_id, &session_id, reason)
            {
                send_nonblocking_error(outbound_weak, err.to_string());
            }
        }
        BrokerFrame::Register { .. } => {
            send_nonblocking_error(outbound_weak, "session is already registered".to_owned());
        }
        BrokerFrame::Command { .. }
        | BrokerFrame::FileRequest { .. }
        | BrokerFrame::Registered { .. }
        | BrokerFrame::DeviceCredential { .. } => {
            send_nonblocking_error(outbound_weak, "unexpected client frame".to_owned());
        }
        BrokerFrame::Error { .. } => {}
    }
}

fn decode_frame(text: &str) -> Result<BrokerFrame, BrokerError> {
    if text.len() > MAX_WS_FRAME_BYTES {
        return Err(BrokerError::PayloadTooLarge);
    }
    serde_json::from_str(text).map_err(|err| BrokerError::Protocol(err.to_string()))
}

fn decode_terminal_chunk(encoded: &str) -> Result<Vec<u8>, BrokerError> {
    // Reject obviously oversized encoded chunks before allocating the decoded buffer.
    let max_encoded = MAX_TERMINAL_CHUNK_BYTES.div_ceil(3) * 4;
    if encoded.len() > max_encoded {
        return Err(BrokerError::PayloadTooLarge);
    }
    let decoded = BASE64
        .decode(encoded.as_bytes())
        .map_err(|_| BrokerError::InvalidPayloadEncoding)?;
    if decoded.len() > MAX_TERMINAL_CHUNK_BYTES {
        return Err(BrokerError::PayloadTooLarge);
    }
    Ok(decoded)
}

fn send_nonblocking_error(outbound_weak: &mpsc::WeakSender<BrokerFrame>, message: String) {
    if let Some(outbound_tx) = outbound_weak.upgrade() {
        let _ = outbound_tx.try_send(BrokerFrame::error(message));
    }
}

async fn write_frame<S>(
    sink: &mut SplitSink<WebSocketStream<S>, WsMessage>,
    frame: &BrokerFrame,
) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Ok(payload) = serde_json::to_string(frame) else {
        return false;
    };
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, sink.send(WsMessage::text(payload))).await,
        Ok(Ok(()))
    )
}

async fn writer_loop<S>(
    mut sink: SplitSink<WebSocketStream<S>, WsMessage>,
    mut outbound_rx: mpsc::Receiver<BrokerFrame>,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    while let Some(frame) = outbound_rx.recv().await {
        if !write_frame(&mut sink, &frame).await {
            return;
        }
    }
    let _ = tokio::time::timeout(WRITE_TIMEOUT, sink.send(WsMessage::Close(None))).await;
}

struct SessionGuard {
    agents: Arc<AgentBroker>,
    asset_id: String,
    session_id: u64,
    writer_task: Option<JoinHandle<()>>,
    unregistered: bool,
}

impl SessionGuard {
    fn new(
        agents: Arc<AgentBroker>,
        asset_id: String,
        session_id: u64,
        writer_task: JoinHandle<()>,
    ) -> Self {
        Self {
            agents,
            asset_id,
            session_id,
            writer_task: Some(writer_task),
            unregistered: false,
        }
    }

    async fn wait_writer_exit(&mut self) {
        if let Some(task) = self.writer_task.as_mut() {
            let _ = task.await;
        }
        self.writer_task = None;
    }

    async fn shutdown(&mut self) {
        if !self.unregistered {
            self.unregistered = true;
            self.agents
                .unregister_session_if_match(&self.asset_id, self.session_id);
        }
        if let Some(mut task) = self.writer_task.take()
            && !task.is_finished()
            && tokio::time::timeout(WRITER_SHUTDOWN_TIMEOUT, &mut task)
                .await
                .is_err()
        {
            task.abort();
        }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if let Some(task) = self.writer_task.take() {
            task.abort();
        }
        if !self.unregistered {
            self.unregistered = true;
            self.agents
                .unregister_session_if_match(&self.asset_id, self.session_id);
        }
    }
}
