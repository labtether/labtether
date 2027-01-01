//! Loopback WebSocket accept helper for `ws_broker_roundtrip` integration tests.

use std::sync::Arc;
use std::time::Duration;

use super::{
    AgentBroker, AgentSessionInfo, BrokerError, BrokerFrame, DEFAULT_OUTBOUND_CAPACITY, HubEvent,
    MAX_WS_FRAME_BYTES, REGISTER_TIMEOUT, TerminalSessionBroker, WRITE_TIMEOUT,
};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const WRITER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Accepts an agent WebSocket stream over `tokio_tungstenite::accept_async` and drives
/// JSON [`BrokerFrame`] registration, heartbeats, correlated command replies, and terminal chunks.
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
            features: Vec::new(),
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

    terminals.close_for_agent(session.session_id);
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
        frame @ (BrokerFrame::TerminalStarted { .. }
        | BrokerFrame::TerminalChunk { .. }
        | BrokerFrame::TerminalClose { .. }) => {
            if let Err(err) = terminals.receive(session, frame) {
                send_nonblocking_error(outbound_weak, err.to_string());
            }
        }
        BrokerFrame::Register { .. } => {
            send_nonblocking_error(outbound_weak, "session is already registered".to_owned());
        }
        BrokerFrame::StackReply { request_id, reply } => {
            agents.stack_answer(session.session_id, &request_id, reply);
        }
        BrokerFrame::Command { .. }
        | BrokerFrame::FileRequest { .. }
        | BrokerFrame::StackRequest { .. }
        | BrokerFrame::Registered { .. }
        | BrokerFrame::DeviceCredential { .. }
        | BrokerFrame::TerminalStart { .. }
        | BrokerFrame::TerminalResize { .. }
        | BrokerFrame::TerminalBreak { .. }
        | BrokerFrame::TerminalAck { .. }
        | BrokerFrame::LogBatch { .. } => {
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
