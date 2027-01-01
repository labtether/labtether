//! Authenticated Axum WebSocket upgrade routes for agent sessions, live Hub
//! events, and interactive terminal streams.

mod agent_session;
mod terminal;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use labtether_hub_core::{HubEngine, TokenRegistry};
use labtether_hub_db::HubStore;
use tokio::sync::broadcast;

use crate::access::Standing;
use crate::agent_access::AgentAccess;
use crate::device_logs::DeviceLogs;
use crate::http_util::{ApiError, extract_bearer};
use crate::recordings::Recordings;
use crate::sign_in_limit::Client;

use crate::ws_broker::{
    AgentBroker, HubEvent, MAX_WS_FRAME_BYTES, RealtimeEventBus, TerminalSessionBroker,
    WRITE_TIMEOUT,
};

const MAX_CONTROL_FRAME_BYTES: usize = 16 * 1024;
const ACCESS_ENDED_REASON: &str = "Your access ended. Sign in again.";
/// How often a quiet socket checks that its caller still has access.
pub(crate) const ACCESS_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Shared state backing [`ws_router`].
#[derive(Clone)]
pub struct WsApiState {
    api_tokens: Arc<TokenRegistry>,
    agent_tokens: Arc<TokenRegistry>,
    agents: Arc<AgentBroker>,
    terminals: Arc<TerminalSessionBroker>,
    events: RealtimeEventBus,
    store: Arc<dyn HubStore>,
    access: AgentAccess,
    engine: Arc<HubEngine>,
    /// `None` when the routes run on their own, as in a test.
    recordings: Option<Recordings>,
    /// `None` when this Hub takes no log lines from agents.
    logs: Option<DeviceLogs>,
}

impl WsApiState {
    /// Builds state from explicit registries, brokers, event bus, and store.
    ///
    /// Pass an `agents` broker created with `Arc::new(events.clone())` so
    /// agent connect, disconnect, and command events reach `/api/v2/events/ws`.
    pub fn new(
        api_tokens: Arc<TokenRegistry>,
        agent_tokens: Arc<TokenRegistry>,
        agents: Arc<AgentBroker>,
        terminals: Arc<TerminalSessionBroker>,
        events: RealtimeEventBus,
        store: Arc<dyn HubStore>,
    ) -> Self {
        Self {
            api_tokens,
            access: AgentAccess::shared_only(Arc::clone(&agent_tokens)),
            agent_tokens,
            agents,
            terminals,
            events,
            engine: Arc::new(HubEngine::with_store(Arc::clone(&store))),
            store,
            recordings: None,
            logs: None,
        }
    }

    /// Admits enrollment tokens and shares alert handling with the HTTP heartbeat.
    pub fn with_access_and_engine(mut self, access: AgentAccess, engine: Arc<HubEngine>) -> Self {
        self.access = access;
        self.engine = engine;
        self
    }

    /// Keeps what terminals show, while an admin wants that.
    pub fn with_recordings(mut self, recordings: Recordings) -> Self {
        self.recordings = Some(recordings);
        self
    }

    /// Takes the log lines that agents send.
    pub(crate) fn with_logs(mut self, logs: DeviceLogs) -> Self {
        self.logs = Some(logs);
        self
    }

    /// Builds fresh in-memory brokers sharing one event bus and allowing
    /// non-empty `api_token` and `agent_token` values.
    pub fn with_tokens(store: Arc<dyn HubStore>, api_token: &str, agent_token: &str) -> Self {
        let api_tokens = Arc::new(TokenRegistry::default());
        if !api_token.is_empty() {
            api_tokens.allow(api_token);
        }
        let agent_tokens = Arc::new(TokenRegistry::default());
        if !agent_token.is_empty() {
            agent_tokens.allow(agent_token);
        }
        let events = RealtimeEventBus::default();
        let agents = Arc::new(AgentBroker::new(Arc::new(events.clone())));
        let terminals = Arc::new(TerminalSessionBroker::default());
        Self::new(api_tokens, agent_tokens, agents, terminals, events, store)
    }

    pub fn api_tokens(&self) -> &Arc<TokenRegistry> {
        &self.api_tokens
    }

    pub fn agent_tokens(&self) -> &Arc<TokenRegistry> {
        &self.agent_tokens
    }

    pub fn agents(&self) -> &Arc<AgentBroker> {
        &self.agents
    }

    pub fn terminals(&self) -> &Arc<TerminalSessionBroker> {
        &self.terminals
    }

    pub fn events(&self) -> &RealtimeEventBus {
        &self.events
    }

    pub fn store(&self) -> &Arc<dyn HubStore> {
        &self.store
    }
}

/// Returns an authenticated Axum [`Router`] for WebSocket upgrade endpoints.
pub fn ws_router(state: WsApiState) -> Router {
    Router::new()
        .route("/api/v2/agents/ws", get(agents_ws))
        .route("/api/v2/events/ws", get(events_ws))
        .route("/api/v2/terminal/{session_id}/ws", get(terminal::connect))
        .with_state(state)
}

async fn agents_ws(State(state): State<WsApiState>, req: Request) -> Response {
    let Some(token) = extract_bearer(req.headers()).map(str::to_owned) else {
        return ApiError::unauthorized().into_response();
    };
    let client = Client::of_request(req.extensions(), req.headers());
    if let Err(refused) = state.access.check(&token, client).await {
        return refused.into_response();
    }
    let (mut parts, _body) = req.into_parts();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    ws.max_message_size(MAX_WS_FRAME_BYTES)
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| agent_session::handle_agent_socket(socket, state, token))
}

async fn events_ws(State(state): State<WsApiState>, req: Request) -> Response {
    if let Err(resp) = require_bearer(&state.api_tokens, req.headers()) {
        return resp;
    }
    let (mut parts, _body) = req.into_parts();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    // Subscribe before completing the upgrade so events emitted during handshake are kept.
    let event_rx = state.events.subscribe();
    let standing = parts.extensions.remove::<Standing>();
    ws.max_message_size(MAX_CONTROL_FRAME_BYTES)
        .max_frame_size(MAX_CONTROL_FRAME_BYTES)
        .on_upgrade(move |socket| handle_events_socket(socket, event_rx, standing))
}

/// Closes the socket when its caller was disabled, signed out or lost the access it needs.
pub(crate) async fn access_ended(socket: &mut WebSocket, standing: Option<&Standing>) -> bool {
    if standing.is_none_or(Standing::holds) {
        return false;
    }
    let _ = send_close(socket, close_code::POLICY, ACCESS_ENDED_REASON).await;
    true
}

async fn handle_events_socket(
    mut socket: WebSocket,
    mut event_rx: broadcast::Receiver<HubEvent>,
    standing: Option<Standing>,
) {
    let mut recheck = tokio::time::interval(ACCESS_CHECK_INTERVAL);
    loop {
        tokio::select! {
            _ = recheck.tick() => {
                if access_ended(&mut socket, standing.as_ref()).await {
                    break;
                }
            }
            received = event_rx.recv() => {
                if access_ended(&mut socket, standing.as_ref()).await {
                    break;
                }
                match received {
                    Ok(event) => {
                        let Ok(payload) = serde_json::to_string(&event) else {
                            continue;
                        };
                        if !send_ws(&mut socket, Message::Text(Utf8Bytes::from(payload))).await {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        let _ = send_ws(&mut socket, Message::Close(None)).await;
                        break;
                    }
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Ping(payload))) => {
                        if !send_ws(&mut socket, Message::Pong(payload)).await {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

pub(crate) async fn send_ws(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

async fn send_close(socket: &mut WebSocket, code: u16, reason: &'static str) -> bool {
    send_ws(
        socket,
        Message::Close(Some(CloseFrame {
            code,
            reason: Utf8Bytes::from_static(reason),
        })),
    )
    .await
}

fn require_bearer(registry: &TokenRegistry, headers: &HeaderMap) -> Result<(), Response> {
    crate::http_util::require_bearer(registry, headers).map_err(IntoResponse::into_response)
}
