//! The screen of a device, shown in the app of a person.
//!
//! A person asks for a ticket for one device and opens a WebSocket with it. The Hub then asks
//! the agent of that device to open a WebSocket of its own and passes VNC from one to the
//! other. The agent connects only to the screen server in its own settings, so no address
//! comes from here. The Hub reads what the person sends and stops what they may not do.

mod limits;
mod one_time;
mod recorder;
mod session;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use labtether_client_core::remote_view::{SCREEN_PROTOCOL, TICKET_HEADER, TICKET_PROTOCOL};
use labtether_hub_core::TokenRegistry;
use labtether_hub_db::unix_now;
use labtether_protocol::canonical_enrollment_asset_id;
use labtether_rfb::Mode;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::access::{self, Standing};
use crate::audit_log::AuditLog;
use crate::http_util::{ApiError, extract_bearer, no_store_json, read_json_body, require_bearer};
use crate::recordings::Recordings;
use crate::ws_broker::AgentBroker;
use limits::{Limits, Person};
use one_time::OneTime;
use session::Session;

/// Lets a person type and click. The route itself needs only `remote-view:read`.
const CONTROL_SCOPE: &str = "remote-view:write";
const VNC: &str = "vnc";
const VNC_PORT: u16 = 5900;
const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_ID_BYTES: usize = 256;
const DEFAULT_TICKET_SECS: u64 = 60;
const MAX_TICKET_SECS: u64 = 300;
/// Longest WebSocket message in both directions.
const MAX_MESSAGE_BYTES: usize = 256 * 1024;

struct Ticket {
    person: Person,
    device: String,
    mode: Mode,
    /// What the person was told, so that nobody is recorded without knowing.
    is_recorded: bool,
}

/// Shared state backing [`remote_view_router`].
#[derive(Clone)]
pub struct RemoteViewState {
    api_tokens: Arc<TokenRegistry>,
    agents: Arc<AgentBroker>,
    audit: AuditLog,
    /// `None` when the routes run on their own, as in a test.
    recordings: Option<Recordings>,
    tickets: Arc<OneTime<Ticket>>,
    /// Sessions that wait for the WebSocket of an agent.
    expected: Arc<OneTime<oneshot::Sender<WebSocket>>>,
    limits: Limits,
}

impl RemoteViewState {
    pub fn new(api_tokens: Arc<TokenRegistry>, agents: Arc<AgentBroker>, audit: AuditLog) -> Self {
        Self {
            api_tokens,
            agents,
            audit,
            recordings: None,
            tickets: Arc::default(),
            expected: Arc::default(),
            limits: Limits::default(),
        }
    }

    pub fn with_recordings(mut self, recordings: Recordings) -> Self {
        self.recordings = Some(recordings);
        self
    }

    fn is_connected(&self, device: &str) -> bool {
        let agents = self.agents.list_connected_agents();
        agents.iter().any(|agent| agent.asset_id == device)
    }
}

/// Returns the routes of Remote View.
pub fn remote_view_router(state: RemoteViewState) -> Router {
    Router::new()
        .route("/api/v2/remote-view/tickets", post(issue_ticket))
        .route("/api/v2/remote-view/ws", get(viewer_ws))
        .route("/api/v2/agents/remote-view/ws", get(agent_ws))
        .with_state(state)
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum WantedMode {
    View,
    /// Also for apps that do not say, which were only ever let in with the right to control.
    #[default]
    Control,
}

/// Older apps also send `issued_for`, which the Hub does not need: it knows who asks.
#[derive(Deserialize)]
struct TicketRequest {
    asset_id: String,
    #[serde(default)]
    mode: WantedMode,
    protocol: Option<String>,
    /// Not used: the device has the address of its screen server in its own settings.
    target_port: Option<u16>,
    ttl_seconds: Option<u64>,
}

#[derive(Serialize)]
struct TicketAnswer {
    token: String,
    asset_id: String,
    protocol: &'static str,
    target_port: u16,
    expires_unix: i64,
    /// Whether the Hub keeps what the person sees. The app must say so.
    recorded: bool,
}

async fn issue_ticket(
    State(state): State<RemoteViewState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let request: TicketRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let seconds = request.ttl_seconds.unwrap_or(DEFAULT_TICKET_SECS);
    if !(1..=MAX_TICKET_SECS).contains(&seconds) {
        let message = format!("ttl_seconds must be between 1 and {MAX_TICKET_SECS}");
        return Err(ApiError::bad_request(message));
    }
    if request.protocol.is_some_and(|name| name != VNC) {
        return Err(ApiError::bad_request("Remote View works with VNC only."));
    }
    let device = canonical_enrollment_asset_id(&request.asset_id);
    if device.is_empty() || device.len() > MAX_ID_BYTES {
        return Err(ApiError::bad_request("asset_id is missing or too long"));
    }
    let mode = match request.mode {
        WantedMode::View => Mode::ViewOnly,
        WantedMode::Control => {
            access::require(CONTROL_SCOPE)?;
            Mode::Control
        }
    };
    let person = caller();
    state.limits.count_try(&person)?;
    state.limits.check(&person, &device)?;
    if !state.is_connected(&device) {
        return Err(ApiError::not_found("This device is offline."));
    }
    let is_recorded = state.recordings.as_ref().is_some_and(Recordings::are_on);
    let ticket = Ticket {
        person,
        device: device.clone(),
        mode,
        is_recorded,
    };
    let token = state
        .tickets
        .issue(ticket, Duration::from_secs(seconds))
        .ok_or_else(|| ApiError::unavailable("The Hub is busy. Try again."))?;
    let answer = TicketAnswer {
        token,
        asset_id: device,
        protocol: VNC,
        target_port: request.target_port.unwrap_or(VNC_PORT),
        expires_unix: unix_now() + seconds as i64,
        recorded: is_recorded,
    };
    Ok(no_store_json(StatusCode::CREATED, answer))
}

fn caller() -> Person {
    match access::current() {
        Some(caller) => Person {
            id: caller.id,
            key_id: caller.key_id,
        },
        None => Person {
            id: access::actor(),
            key_id: None,
        },
    }
}

async fn viewer_ws(
    State(state): State<RemoteViewState>,
    request: Request,
) -> Result<Response, ApiError> {
    require_bearer(&state.api_tokens, request.headers())?;
    let ticket = ticket_of(request.headers());
    let person = caller();
    let ticket = ticket
        .and_then(|ticket| state.tickets.redeem(ticket))
        .filter(|ticket| ticket.person == person)
        .ok_or_else(|| ApiError::forbidden("This ticket is not valid. Connect again."))?;
    if ticket.mode == Mode::Control {
        access::require(CONTROL_SCOPE)?;
    }
    let place = state.limits.take(person, ticket.device.clone())?;
    let actor = access::actor();
    let (mut parts, _) = request.into_parts();
    let upgrade = match upgrade(&mut parts).await {
        Ok(upgrade) => upgrade,
        Err(refusal) => return Ok(refusal),
    };
    let session = Session {
        state,
        actor,
        device: ticket.device,
        mode: ticket.mode,
        is_recorded: ticket.is_recorded,
        standing: parts.extensions.remove::<Standing>(),
        place: Some(place),
    };
    // A browser hangs up when the Hub takes none of the protocols that it offered. The answer
    // does not repeat the ticket.
    let upgrade = upgrade.protocols([SCREEN_PROTOCOL]);
    Ok(upgrade.on_upgrade(move |viewer| session.run(viewer)))
}

/// The ticket from its header, or from the protocols that a page in a browser offers.
fn ticket_of(headers: &HeaderMap) -> Option<&str> {
    if let Some(ticket) = headers.get(TICKET_HEADER) {
        return ticket.to_str().ok();
    }
    let offers = headers.get_all(header::SEC_WEBSOCKET_PROTOCOL);
    let mut offers = offers
        .iter()
        .filter_map(|offers| offers.to_str().ok())
        .flat_map(|offers| offers.split(','));
    offers.find_map(|offer| offer.trim().strip_prefix(TICKET_PROTOCOL))
}

/// The agent proves with the secret from the Hub that it is the one that was asked.
async fn agent_ws(State(state): State<RemoteViewState>, request: Request) -> Response {
    let secret = extract_bearer(request.headers());
    let Some(session) = secret.and_then(|secret| state.expected.redeem(secret)) else {
        return ApiError::unauthorized().into_response();
    };
    let (mut parts, _) = request.into_parts();
    match upgrade(&mut parts).await {
        Ok(upgrade) => upgrade.on_upgrade(|agent| async move {
            let _ = session.send(agent);
        }),
        Err(refusal) => refusal,
    }
}

async fn upgrade(parts: &mut axum::http::request::Parts) -> Result<WebSocketUpgrade, Response> {
    WebSocketUpgrade::from_request_parts(parts, &())
        .await
        .map(|upgrade| {
            upgrade
                .max_message_size(MAX_MESSAGE_BYTES)
                .max_frame_size(MAX_MESSAGE_BYTES)
        })
        .map_err(IntoResponse::into_response)
}
