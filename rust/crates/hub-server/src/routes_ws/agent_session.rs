//! Upgraded `/api/v2/agents/ws` session loop bridging Axum WebSockets to
//! `AgentBroker`, `TerminalSessionBroker`, `RealtimeEventBus`, and `HubStore`.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, Utf8Bytes, WebSocket};
use data_encoding::BASE64;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use labtether_hub_db::{StoredAsset, unix_now};
use labtether_protocol::HeartbeatData;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::ws_broker::{
    AgentBroker, AgentSessionInfo, BrokerError, BrokerFrame, DEFAULT_OUTBOUND_CAPACITY, HubEvent,
    MAX_TERMINAL_CHUNK_BYTES, MAX_WS_FRAME_BYTES, REGISTER_TIMEOUT, WRITE_TIMEOUT,
};

use super::WsApiState;

const WRITER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) async fn handle_agent_socket(socket: WebSocket, state: WsApiState, token: String) {
    let (mut sink, mut reader) = socket.split();

    let (asset_id, platform, capabilities) = match await_registration(&mut sink, &mut reader).await
    {
        Ok(reg) => reg,
        Err(err) => {
            let _ = write_frame(&mut sink, &BrokerFrame::error(err.to_string())).await;
            let _ = sink.close().await;
            return;
        }
    };

    let credential = match state.access.admit(&token, &asset_id).await {
        Ok(credential) => credential,
        Err(refusal) => {
            let _ = write_frame(&mut sink, &refusal.into_frame()).await;
            let _ = sink.close().await;
            return;
        }
    };

    let (outbound_tx, outbound_rx) = mpsc::channel(DEFAULT_OUTBOUND_CAPACITY);
    let outbound_weak = outbound_tx.downgrade();
    let session = match state
        .agents
        .register_session(asset_id, platform, capabilities, outbound_tx)
    {
        Ok(session) => session,
        Err(err) => {
            let _ = write_frame(&mut sink, &BrokerFrame::error(err.to_string())).await;
            let _ = sink.close().await;
            return;
        }
    };

    let mut guard = SessionGuard::new(
        Arc::clone(&state.agents),
        session.asset_id.clone(),
        session.session_id,
        tokio::spawn(writer_loop(sink, outbound_rx)),
    );

    // The token may have been revoked between the check above and the registration.
    if !state.access.still_admits(&token, &session.asset_id) {
        guard.shutdown().await;
        return;
    }

    let Some(initial_tx) = outbound_weak.upgrade() else {
        return;
    };
    if initial_tx
        .try_send(BrokerFrame::Registered {
            asset_id: session.asset_id.clone(),
            session_id: session.session_id,
        })
        .is_err()
    {
        return;
    }
    if let Some(credential) = credential
        && initial_tx
            .try_send(BrokerFrame::DeviceCredential {
                asset_id: session.asset_id.clone(),
                credential,
            })
            .is_err()
    {
        return;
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
            Message::Text(text) => {
                let frame = match decode_frame(text.as_str()) {
                    Ok(frame) => frame,
                    Err(err) => {
                        send_nonblocking_error(&outbound_weak, err.to_string());
                        continue;
                    }
                };
                handle_client_frame(frame, &session, &state, &outbound_weak).await;
            }
            Message::Binary(_) => {
                send_nonblocking_error(
                    &outbound_weak,
                    "binary frames are not supported; send JSON text".to_owned(),
                );
            }
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Close(_) => break,
        }
    }

    guard.shutdown().await;
}

async fn await_registration(
    sink: &mut SplitSink<WebSocket, Message>,
    reader: &mut SplitStream<WebSocket>,
) -> Result<(String, String, Vec<String>), BrokerError> {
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
            Message::Text(text) => match decode_frame(text.as_str())? {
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
            Message::Ping(payload) => {
                let _ =
                    tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Pong(payload))).await;
            }
            Message::Pong(_) => continue,
            Message::Close(_) => {
                return Err(BrokerError::Protocol(
                    "socket closed before registration".to_owned(),
                ));
            }
            Message::Binary(_) => {
                return Err(BrokerError::Protocol(
                    "first frame must be JSON text register".to_owned(),
                ));
            }
        }
    }
}

async fn handle_client_frame(
    frame: BrokerFrame,
    session: &AgentSessionInfo,
    state: &WsApiState,
    outbound_weak: &mpsc::WeakSender<BrokerFrame>,
) {
    match frame {
        BrokerFrame::Heartbeat { mut data } => {
            // Always bind inbound heartbeats to the registered session asset ID.
            data.asset_id = session.asset_id.clone();
            let refusal = state.access.name_refusal(&session.asset_id, &data.name);
            if let Some(refusal) = refusal.await {
                if let Some(outbound_tx) = outbound_weak.upgrade() {
                    let _ = outbound_tx.try_send(refusal.into_frame());
                }
                state.agents.unregister_session(&session.asset_id);
                return;
            }
            state.agents.note_stacks(session, &data.capabilities);
            let stored = stored_asset_from_heartbeat(session, &data);
            let alert = match state.engine.record_device(stored, &data).await {
                Ok(alert) => alert,
                Err(err) => {
                    send_nonblocking_error(
                        outbound_weak,
                        format!("failed to persist heartbeat: {err}"),
                    );
                    return;
                }
            };
            state.events.publish(HubEvent::HeartbeatReceived {
                asset_id: session.asset_id.clone(),
                heartbeat: data,
            });
            if let Some(alert) = alert {
                state.events.publish(HubEvent::AlertChanged {
                    asset_id: alert.asset_id,
                    active: alert.active,
                    acknowledged: alert.acknowledged,
                    summary: alert.summary,
                });
            }
        }
        BrokerFrame::Reply { request_id, reply } => {
            // AgentBroker::dispatch_command publishes HubEvent::CommandCompleted when resolved.
            state.agents.resolve_reply_for_session(
                &session.asset_id,
                session.session_id,
                &request_id,
                reply,
            );
        }
        BrokerFrame::TerminalChunk { session_id, data } => {
            let bytes = match decode_terminal_chunk(&data) {
                Ok(bytes) => bytes,
                Err(err) => {
                    send_nonblocking_error(outbound_weak, err.to_string());
                    return;
                }
            };
            if let Err(err) =
                state
                    .terminals
                    .broadcast_output_for_asset(&session.asset_id, &session_id, bytes)
            {
                send_nonblocking_error(outbound_weak, err.to_string());
            }
        }
        BrokerFrame::TerminalResize {
            session_id,
            cols,
            rows,
        } => {
            if let Err(err) =
                state
                    .terminals
                    .resize_for_asset(&session.asset_id, &session_id, cols, rows)
            {
                send_nonblocking_error(outbound_weak, err.to_string());
            }
        }
        BrokerFrame::TerminalClose { session_id, reason } => {
            if let Err(err) =
                state
                    .terminals
                    .close_session_for_asset(&session.asset_id, &session_id, reason)
            {
                send_nonblocking_error(outbound_weak, err.to_string());
            }
        }
        BrokerFrame::Register { .. } => {
            send_nonblocking_error(outbound_weak, "session is already registered".to_owned());
        }
        BrokerFrame::StackReply { request_id, reply } => {
            state
                .agents
                .stack_answer(session.session_id, &request_id, reply);
        }
        BrokerFrame::Command { .. }
        | BrokerFrame::StackRequest { .. }
        | BrokerFrame::Registered { .. }
        | BrokerFrame::DeviceCredential { .. } => {
            send_nonblocking_error(outbound_weak, "unexpected client frame".to_owned());
        }
        BrokerFrame::Error { .. } => {}
    }
}

fn stored_asset_from_heartbeat(session: &AgentSessionInfo, data: &HeartbeatData) -> StoredAsset {
    let name = if data.name.trim().is_empty() {
        session.asset_id.clone()
    } else {
        data.name.trim().to_owned()
    };
    let status = if data.status.trim().is_empty() {
        "online".to_owned()
    } else {
        data.status.trim().to_owned()
    };
    let platform = if data.platform.trim().is_empty() {
        session.platform.clone()
    } else {
        data.platform.trim().to_owned()
    };
    let capabilities = if data.capabilities.is_empty() {
        session.capabilities.clone()
    } else {
        data.capabilities.clone()
    };
    StoredAsset {
        asset_id: session.asset_id.clone(),
        name,
        status,
        platform,
        capabilities,
        last_seen_unix: unix_now(),
        ..StoredAsset::default()
    }
}

fn decode_frame(text: &str) -> Result<BrokerFrame, BrokerError> {
    if text.len() > MAX_WS_FRAME_BYTES {
        return Err(BrokerError::PayloadTooLarge);
    }
    serde_json::from_str(text).map_err(|err| BrokerError::Protocol(err.to_string()))
}

fn decode_terminal_chunk(encoded: &str) -> Result<Vec<u8>, BrokerError> {
    // Reject oversized encoded chunks before allocating the decoded buffer.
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

async fn write_frame(sink: &mut SplitSink<WebSocket, Message>, frame: &BrokerFrame) -> bool {
    let Ok(payload) = serde_json::to_string(frame) else {
        return false;
    };
    matches!(
        tokio::time::timeout(
            WRITE_TIMEOUT,
            sink.send(Message::Text(Utf8Bytes::from(payload)))
        )
        .await,
        Ok(Ok(()))
    )
}

async fn writer_loop(
    mut sink: SplitSink<WebSocket, Message>,
    mut outbound_rx: mpsc::Receiver<BrokerFrame>,
) {
    while let Some(frame) = outbound_rx.recv().await {
        if !write_frame(&mut sink, &frame).await {
            return;
        }
    }
    let _ = tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Close(None))).await;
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
