//! `/api/v2/terminal/{session_id}/ws`: one shell on one socket.
//!
//! Binary frames carry the shell's own bytes in both directions. Text frames
//! are JSON: the app sends `{"action":"resize","cols":120,"rows":40}`, the Hub
//! sends `{"event":"closed","reason":"The shell ended."}` before it closes.
//! The shell ends with the socket, whatever closes it.

use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{FromRequestParts, Path, Request, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::{ACCESS_CHECK_INTERVAL, WsApiState, access_ended, require_bearer, send_close, send_ws};
use crate::access::{self, Standing};
use crate::http_util::ApiError;
use crate::recordings::{Recorder, RecordingKind};
use crate::ws_broker::{
    AttachedTerminal, MAX_TERMINAL_CHUNK_BYTES, MAX_WS_FRAME_BYTES, TerminalEvent, TerminalRefusal,
    TerminalSize,
};

const OVERSIZED_REASON: &str = "This is too much input at once.";
const UNREADABLE_REASON: &str = "This message is not known.";
const CLOSED_BY_APP: &str = "Closed in the app.";
const ACCESS_ENDED: &str = "The person's access ended.";

/// What the app may say besides typing.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Control {
    Resize { cols: i64, rows: i64 },
}

/// Why the socket stopped, for the audit log.
enum Stop {
    /// The shell ended before the socket did.
    ShellEnded,
    Because(&'static str),
    Lost,
}

pub(super) async fn connect(
    State(state): State<WsApiState>,
    Path(session_id): Path<String>,
    req: Request,
) -> Response {
    if let Err(resp) = require_bearer(&state.api_tokens, req.headers()) {
        return resp;
    }
    let (mut parts, _body) = req.into_parts();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    let shell = match state.terminals.attach(&session_id, &access::owner_key()) {
        Ok(shell) => shell,
        Err(TerminalRefusal::InUse) => {
            return ApiError::conflict("This terminal is already open in another window.")
                .into_response();
        }
        Err(_) => return ApiError::not_found("This terminal is no longer open.").into_response(),
    };
    let standing = parts.extensions.remove::<Standing>();
    let actor = access::actor();
    // Keep the transport cap above MAX_TERMINAL_CHUNK_BYTES so oversized chunks
    // receive an explicit RFC 6455 close code 1009.
    ws.max_message_size(MAX_WS_FRAME_BYTES)
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |mut socket| async move {
            let mut shell = shell;
            let mut recorder = record(&state, &shell, &actor).await;
            let end = pump(&mut socket, &mut shell, standing.as_ref(), &mut recorder).await;
            drop(recorder);
            match end {
                Stop::Because(reason) => shell.end(reason),
                Stop::ShellEnded | Stop::Lost => drop(shell),
            }
        })
}

/// Starts the recording that the person was told about.
async fn record(state: &WsApiState, shell: &AttachedTerminal, actor: &str) -> Option<Recorder> {
    let (device, size) = shell.to_record.as_ref()?;
    let recordings = state.recordings.as_ref()?;
    let recorder = recordings.start(RecordingKind::Terminal, device, actor);
    let mut recorder = recorder.await?;
    set_size(&mut recorder, *size);
    Some(recorder)
}

fn set_size(recorder: &mut Recorder, size: TerminalSize) {
    let count = |cells: i64| u16::try_from(cells).unwrap_or(u16::MAX);
    recorder.size(count(size.cols), count(size.rows));
}

/// Moves bytes until either side ends.
async fn pump(
    socket: &mut WebSocket,
    shell: &mut AttachedTerminal,
    standing: Option<&Standing>,
    recorder: &mut Option<Recorder>,
) -> Stop {
    let mut recheck = tokio::time::interval(ACCESS_CHECK_INTERVAL);
    loop {
        tokio::select! {
            _ = recheck.tick() => {
                if access_ended(socket, standing).await {
                    return Stop::Because(ACCESS_ENDED);
                }
            }
            event = shell.next() => {
                if access_ended(socket, standing).await {
                    return Stop::Because(ACCESS_ENDED);
                }
                match event {
                    Some(TerminalEvent::Output(bytes)) => {
                        if let Some(recorder) = recorder {
                            recorder.output(&bytes);
                        }
                        let size = bytes.len();
                        if !send_ws(socket, Message::Binary(bytes.into())).await
                            || !shell.took(size).await
                        {
                            return Stop::Lost;
                        }
                    }
                    Some(TerminalEvent::Closed { reason }) => {
                        let text = serde_json::json!({"event": "closed", "reason": reason});
                        let text = Utf8Bytes::from(text.to_string());
                        if send_ws(socket, Message::Text(text)).await {
                            let _ = send_ws(socket, Message::Close(None)).await;
                        }
                        return Stop::ShellEnded;
                    }
                    None => return Stop::ShellEnded,
                }
            }
            incoming = socket.recv() => {
                if access_ended(socket, standing).await {
                    return Stop::Because(ACCESS_ENDED);
                }
                match incoming {
                    Some(Ok(Message::Binary(data))) => {
                        if data.len() > MAX_TERMINAL_CHUNK_BYTES {
                            let _ = send_close(socket, close_code::SIZE, OVERSIZED_REASON).await;
                            return Stop::Because(OVERSIZED_REASON);
                        }
                        // False when the agent is gone; its end arrives as an event.
                        let _ = shell.input(&data).await;
                    }
                    Some(Ok(Message::Text(text))) => {
                        let size = match serde_json::from_str(text.as_str()) {
                            Ok(Control::Resize { cols, rows }) => TerminalSize::new(cols, rows),
                            Err(_) => {
                                let code = close_code::UNSUPPORTED;
                                let _ = send_close(socket, code, UNREADABLE_REASON).await;
                                return Stop::Because(UNREADABLE_REASON);
                            }
                        };
                        if let Ok(size) = size {
                            if let Some(recorder) = recorder {
                                set_size(recorder, size);
                            }
                            let _ = shell.resize(size).await;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if !send_ws(socket, Message::Pong(payload)).await {
                            return Stop::Lost;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) => return Stop::Because(CLOSED_BY_APP),
                    None | Some(Err(_)) => return Stop::Lost,
                }
            }
        }
    }
}
