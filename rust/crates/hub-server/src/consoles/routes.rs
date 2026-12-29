//! HTTP routes for managing and opening IPMI SOL and local hardware serial consoles.

use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use labtether_client_core::consoles::{ConsoleDraft, ConsoleKind, ConsoleRecord, ConsoleTest};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};

use super::Consoles;
use crate::access;
use crate::edits::finish;
use crate::http_util::{self, ApiError, no_store_json, read_json_body, read_optional_json_body};
use crate::ipmi::open_sol;
use crate::recordings::Recordings;
use crate::routes_realtime::{TerminalSessionStatus, map_broker_error};
use crate::ws_broker::{
    DirectTerminalSink, MAX_TERMINALS_PER_PERSON, OpeningTerminal, TerminalRefusal, TerminalSize,
};

const MAX_REQUEST_BYTES: usize = 16 * 1024;
const START_LIMIT: Duration = Duration::from_secs(10);
const ATTACH_LIMIT: Duration = Duration::from_secs(15);

#[derive(Default, Deserialize)]
struct OpenConsoleRequest {
    #[serde(default = "default_cols")]
    cols: i64,
    #[serde(default = "default_rows")]
    rows: i64,
}

const fn default_cols() -> i64 {
    120
}

const fn default_rows() -> i64 {
    40
}

pub fn consoles_router(state: Consoles) -> Router {
    Router::new()
        .route("/api/v2/consoles", get(list).post(add))
        .route("/api/v2/consoles/test", post(test_new))
        .route("/api/v2/consoles/{id}", patch(change).delete(remove))
        .route("/api/v2/consoles/{id}/test", post(test_saved))
        .route("/api/v2/consoles/{id}/open", post(open))
        .with_state(state)
}

fn require_bearer(state: &Consoles, headers: &HeaderMap) -> Result<(), ApiError> {
    http_util::require_bearer(state.realtime().api_tokens(), headers)
}

async fn list(
    State(state): State<Consoles>,
    headers: HeaderMap,
) -> Result<Json<Vec<ConsoleRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.list()))
}

async fn add(
    State(state): State<Consoles>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ConsoleRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let draft = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let actor = access::actor();
    let added = finish(async move { state.add(&actor, draft).await }).await?;
    Ok((StatusCode::CREATED, Json(added)))
}

async fn change(
    State(state): State<Consoles>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ConsoleRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let draft = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let actor = access::actor();
    let updated = finish(async move { state.change(&actor, &id, draft).await }).await?;
    Ok(Json(updated))
}

async fn remove(
    State(state): State<Consoles>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    finish(async move { state.remove(&actor, &id).await }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn test_new(
    State(state): State<Consoles>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ConsoleTest>, ApiError> {
    require_bearer(&state, &headers)?;
    let draft: ConsoleDraft = read_json_body(body, MAX_REQUEST_BYTES).await?;
    Ok(Json(state.test(None, draft).await?))
}

async fn test_saved(
    State(state): State<Consoles>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ConsoleTest>, ApiError> {
    require_bearer(&state, &headers)?;
    let draft: ConsoleDraft = read_optional_json_body(body, MAX_REQUEST_BYTES).await?;
    Ok(Json(state.test(Some(&id), draft).await?))
}

async fn open(
    State(state): State<Consoles>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_bearer(&state, &headers)?;
    let req: OpenConsoleRequest = read_optional_json_body(body, MAX_REQUEST_BYTES).await?;
    let size = TerminalSize::new(req.cols, req.rows).map_err(map_broker_error)?;
    let (owner, actor) = (access::owner_key(), access::actor());
    let saved = state.get_saved(&id)?;
    let is_recorded = state
        .realtime()
        .recordings()
        .is_some_and(Recordings::are_on);
    let target_id = saved
        .asset_id
        .clone()
        .unwrap_or_else(|| format!("console:{}", saved.id));
    let console_name = saved.name.clone();

    let work = tokio::spawn(async move {
        let opened = match saved.kind {
            ConsoleKind::IpmiSol => {
                open_ipmi_session(&state, &saved, &owner, &target_id, size, is_recorded).await
            }
            ConsoleKind::Serial => {
                open_serial_session(&state, &saved, &owner, size, is_recorded).await
            }
        };
        let (outcome, detail) = match &opened {
            Ok(_) => ("succeeded", ""),
            Err((outcome, error)) => (*outcome, error.message()),
        };
        state
            .realtime()
            .audit()
            .record_for(&actor, "terminal.open", &console_name, outcome, detail)
            .await;
        let opening = opened.map_err(|(_, error)| error)?;
        let status = TerminalSessionStatus {
            session_id: opening.session_id.clone(),
            asset_id: target_id,
            cols: size.cols,
            rows: size.rows,
            recorded: is_recorded,
        };
        tokio::spawn(watch_console(state, opening, actor, console_name));
        Ok(no_store_json(StatusCode::CREATED, status))
    });

    work.await
        .map_err(|_| ApiError::internal("The Hub could not open this console."))?
}

async fn open_ipmi_session(
    state: &Consoles,
    saved: &super::store::SavedConsole,
    owner: &str,
    target_id: &str,
    size: TerminalSize,
    is_recorded: bool,
) -> Result<OpeningTerminal, (&'static str, ApiError)> {
    let cfg = state.ipmi_config(saved).map_err(|err| ("refused", err))?;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (closed_tx, closed_rx) = oneshot::channel::<String>();
    let sol = open_sol(&cfg, out_tx, closed_tx)
        .await
        .map_err(|err| ("failed", ApiError::bad_gateway(err.to_string())))?;

    let sink = DirectTerminalSink {
        input_tx: sol.channels.input_tx,
        break_tx: sol.channels.break_tx,
        close_tx: sol.channels.close_tx.clone(),
    };
    let opening = match state.realtime().terminals().open_direct(
        owner,
        target_id.to_owned(),
        size,
        is_recorded,
        sink,
    ) {
        Ok(opening) => opening,
        Err(refusal) => {
            let _ = sol
                .channels
                .close_tx
                .try_send("Broker rejected session.".to_owned());
            return Err(("refused", refused(refusal, &saved.name)));
        }
    };

    let broker = state.realtime().terminals().clone();
    let session_id = opening.session_id.clone();
    tokio::spawn(async move {
        let mut closed_rx = closed_rx;
        loop {
            tokio::select! {
                biased;
                maybe_bytes = out_rx.recv() => {
                    let Some(bytes) = maybe_bytes else { break; };
                    if !broker.push_direct_output(&session_id, bytes) {
                        break;
                    }
                }
                reason = &mut closed_rx => {
                    let text = reason.unwrap_or_else(|_| "IPMI SOL session ended.".to_owned());
                    broker.close(&session_id, &text);
                    return;
                }
            }
        }
        let reason = closed_rx
            .await
            .unwrap_or_else(|_| "IPMI SOL session ended.".to_owned());
        broker.close(&session_id, &reason);
    });

    Ok(opening)
}

async fn open_serial_session(
    state: &Consoles,
    saved: &super::store::SavedConsole,
    owner: &str,
    size: TerminalSize,
    is_recorded: bool,
) -> Result<OpeningTerminal, (&'static str, ApiError)> {
    let asset_id = saved.asset_id.as_deref().unwrap_or_default();
    let connection = state.realtime().agents().connection(asset_id);
    let mut opening = state
        .realtime()
        .terminals()
        .open_serial(
            owner,
            connection,
            size,
            is_recorded,
            saved.device_path.clone(),
            saved.baud_rate,
        )
        .map_err(|refusal| ("refused", refused(refusal, &saved.name)))?;
    match tokio::time::timeout(START_LIMIT, &mut opening.started).await {
        Ok(Ok(())) => Ok(opening),
        Ok(Err(_)) => {
            let reason = opening.ended.await.unwrap_or_default();
            let message = format!("{} could not open the serial port. {reason}", saved.name);
            Err(("failed", ApiError::bad_gateway(message.trim())))
        }
        Err(_) => {
            state.realtime().terminals().close(
                &opening.session_id,
                "The device did not open the serial port in time.",
            );
            Err((
                "no answer",
                ApiError::gateway_timeout(format!(
                    "{} did not open the serial port in time.",
                    saved.name
                )),
            ))
        }
    }
}

async fn watch_console(
    state: Consoles,
    opening: OpeningTerminal,
    actor: String,
    console_name: String,
) {
    let OpeningTerminal {
        session_id,
        mut ended,
        ..
    } = opening;
    let reason = match tokio::time::timeout(ATTACH_LIMIT, &mut ended).await {
        Ok(reason) => reason,
        Err(_) => {
            state
                .realtime()
                .terminals()
                .close_unattached(&session_id, "No app connected to it.");
            ended.await
        }
    };
    let reason = reason.unwrap_or_default();
    state
        .realtime()
        .audit()
        .record_for(
            &actor,
            "terminal.close",
            &console_name,
            "succeeded",
            &reason,
        )
        .await;
}

fn refused(refusal: TerminalRefusal, name: &str) -> ApiError {
    match refusal {
        TerminalRefusal::NotConnected => ApiError::conflict(format!("{name} is not connected.")),
        TerminalRefusal::NotOffered => {
            ApiError::conflict(format!("{name} does not offer a serial console."))
        }
        TerminalRefusal::PersonFull => ApiError::too_many_requests(format!(
            "You have {MAX_TERMINALS_PER_PERSON} open terminals. Close one first."
        )),
        TerminalRefusal::HubFull => {
            ApiError::too_many_requests("The Hub has too many open terminals.")
        }
        TerminalRefusal::Unknown | TerminalRefusal::InUse => {
            ApiError::not_found("This console is no longer open.")
        }
    }
}
