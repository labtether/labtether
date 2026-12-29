//! `/api/v2/terminal/sessions`: open a shell on a device, list your own.
//!
//! A new shell waits a short time for its socket, see `routes_ws::terminal`.

use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;

use super::{
    RealtimeApiState, TERMINAL_STATUS_OK, TerminalSessionStatus, TerminalSessionsResponse,
    map_broker_error, require_bearer,
};
use crate::access;
use crate::http_util::{ApiError, no_store_json, read_json_body};
use crate::recordings::Recordings;
use crate::ws_broker::{
    MAX_TERMINALS_PER_PERSON, OpeningTerminal, TerminalRefusal, TerminalSessionInfo, TerminalSize,
};

const MAX_REQUEST_BYTES: usize = 4 * 1024;
/// How long a device may take to start a shell.
const START_LIMIT: Duration = Duration::from_secs(10);
/// How long a new shell waits for its socket.
const ATTACH_LIMIT: Duration = Duration::from_secs(15);
const NOT_JOINED: &str = "No app connected to it.";
const START_TIMED_OUT: &str = "The device did not start a shell in time.";

#[derive(Deserialize)]
struct OpenRequest {
    asset_id: String,
    cols: i64,
    rows: i64,
}

impl From<TerminalSessionInfo> for TerminalSessionStatus {
    fn from(info: TerminalSessionInfo) -> Self {
        Self {
            session_id: info.session_id,
            asset_id: info.asset_id,
            cols: info.size.cols,
            rows: info.size.rows,
            recorded: info.is_recorded,
        }
    }
}

pub(super) async fn list(
    State(state): State<RealtimeApiState>,
    headers: HeaderMap,
) -> Result<Json<TerminalSessionsResponse>, ApiError> {
    require_bearer(&state, &headers)?;
    let sessions: Vec<TerminalSessionStatus> = state
        .terminals
        .list(&access::owner_key())
        .into_iter()
        .map(Into::into)
        .collect();
    Ok(Json(TerminalSessionsResponse {
        status: TERMINAL_STATUS_OK.to_owned(),
        active_count: Some(sessions.len()),
        sessions,
    }))
}

pub(super) async fn open(
    State(state): State<RealtimeApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_bearer(&state, &headers)?;
    let request: OpenRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let size = TerminalSize::new(request.cols, request.rows).map_err(map_broker_error)?;
    let (owner, actor) = (access::owner_key(), access::actor());
    let Some(device) = state.devices.find(&request.asset_id).await else {
        return Err(ApiError::not_found("The Hub does not know this device."));
    };
    let asset_id = device.asset_id;
    let name = match device.name.trim() {
        "" => asset_id.clone(),
        name => name.to_owned(),
    };
    let is_recorded = state.recordings.as_ref().is_some_and(Recordings::are_on);
    // An app that goes away must not keep the shell open or out of the audit log.
    let work = tokio::spawn(async move {
        let opened = start(&state, &owner, &asset_id, &name, (size, is_recorded)).await;
        let (outcome, detail) = match &opened {
            Ok(_) => ("succeeded", ""),
            Err((outcome, error)) => (*outcome, error.message()),
        };
        state
            .audit
            .record_for(&actor, "terminal.open", &asset_id, outcome, detail)
            .await;
        let opening = opened.map_err(|(_, error)| error)?;
        let status = TerminalSessionStatus {
            session_id: opening.session_id.clone(),
            asset_id: asset_id.clone(),
            cols: size.cols,
            rows: size.rows,
            recorded: is_recorded,
        };
        tokio::spawn(watch(state, opening, actor, asset_id));
        Ok(no_store_json(StatusCode::CREATED, status))
    });
    work.await
        .map_err(|_| ApiError::internal("The Hub could not open this terminal."))?
}

/// Opens the shell and waits until it runs.
async fn start(
    state: &RealtimeApiState,
    owner: &str,
    asset_id: &str,
    name: &str,
    (size, is_recorded): (TerminalSize, bool),
) -> Result<OpeningTerminal, (&'static str, ApiError)> {
    let connection = state.agents.connection(asset_id);
    let mut opening = state
        .terminals
        .open(owner, connection, size, is_recorded)
        .map_err(|refusal| ("refused", refused(refusal, name)))?;
    match tokio::time::timeout(START_LIMIT, &mut opening.started).await {
        Ok(Ok(())) => Ok(opening),
        Ok(Err(_)) => {
            let reason = opening.ended.await.unwrap_or_default();
            let message = format!("{name} could not open a terminal. {reason}");
            Err(("failed", ApiError::bad_gateway(message.trim())))
        }
        Err(_) => {
            state.terminals.close(&opening.session_id, START_TIMED_OUT);
            let message = format!("{name} did not open a terminal in time.");
            Err(("no answer", ApiError::gateway_timeout(message)))
        }
    }
}

/// Ends a shell nobody joins, and records the end of every shell.
async fn watch(state: RealtimeApiState, opening: OpeningTerminal, actor: String, asset_id: String) {
    let OpeningTerminal {
        session_id,
        mut ended,
        ..
    } = opening;
    let reason = match tokio::time::timeout(ATTACH_LIMIT, &mut ended).await {
        Ok(reason) => reason,
        Err(_) => {
            state.terminals.close_unattached(&session_id, NOT_JOINED);
            ended.await
        }
    };
    let reason = reason.unwrap_or_default();
    state
        .audit
        .record_for(&actor, "terminal.close", &asset_id, "succeeded", &reason)
        .await;
}

pub(super) async fn send_break(
    State(state): State<RealtimeApiState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    state
        .terminals
        .send_break(&session_id, &access::owner_key())
        .map_err(|refusal| refused(refusal, "This console"))?;
    Ok(StatusCode::NO_CONTENT)
}

fn refused(refusal: TerminalRefusal, name: &str) -> ApiError {
    match refusal {
        TerminalRefusal::NotConnected => ApiError::conflict(format!("{name} is not connected.")),
        TerminalRefusal::NotOffered => {
            ApiError::conflict(format!("{name} does not offer a terminal."))
        }
        TerminalRefusal::PersonFull => ApiError::too_many_requests(format!(
            "You have {MAX_TERMINALS_PER_PERSON} open terminals. Close one first."
        )),
        TerminalRefusal::HubFull => {
            ApiError::too_many_requests("The Hub has too many open terminals.")
        }
        TerminalRefusal::Unknown | TerminalRefusal::InUse => {
            ApiError::not_found("This terminal is no longer open.")
        }
    }
}
