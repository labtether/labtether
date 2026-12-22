//! The output of a container over a WebSocket.
//!
//! One task reads from Docker as fast as it writes. Another sends to the app ten times a second.
//! When a container writes faster than that, the oldest lines are left out and counted, so the
//! app stays at the present and the Hub holds a bounded amount.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Path, Request, State};
use axum::response::{IntoResponse, Response};
use labtether_client_core::containers::{LogLineRecord, LogMessage, MAX_LOG_TAIL};
use labtether_connector_docker::{ConnectorError, LogLine, LogRequest, LogStream};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

use super::super::{ConnectorsApiState, require_bearer};
use super::detail::inspect;
use super::{ApiError, refusal};
use crate::access::Standing;
use crate::http_util::query_value;
use crate::routes_ws::{ACCESS_CHECK_INTERVAL, access_ended, send_ws};

/// Open logs of all people together.
static OPEN: Semaphore = Semaphore::const_new(64);

const SEND_EVERY: Duration = Duration::from_millis(100);
/// The app takes a log for lost when nothing comes for longer.
const PING_EVERY: Duration = Duration::from_secs(30);
const DEFAULT_TAIL: u32 = 500;
/// Most lines that wait to be sent, next to the tail that was asked for.
const MAX_HELD_LINES: usize = 1_000;
const MAX_HELD_BYTES: usize = 2 * 1024 * 1024;
const MAX_MESSAGE_BYTES: usize = 128 * 1024;
/// Nothing that a person sends here is needed.
const MAX_INCOMING_BYTES: usize = 1024;

/// Lines between the two tasks.
struct Held {
    lines: VecDeque<LogLine>,
    bytes: usize,
    max_lines: usize,
    skipped: u64,
    /// How the output ended, in a sentence.
    end: Option<String>,
}

fn size(line: &LogLine) -> usize {
    line.time.len() + line.text.len() + 24
}

impl Held {
    fn new(max_lines: usize) -> Self {
        Self {
            lines: VecDeque::new(),
            bytes: 0,
            max_lines,
            skipped: 0,
            end: None,
        }
    }

    fn put(&mut self, line: LogLine) {
        self.bytes += size(&line);
        self.lines.push_back(line);
        while self.lines.len() > self.max_lines || self.bytes > MAX_HELD_BYTES {
            let Some(oldest) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= size(&oldest);
            self.skipped += 1;
        }
    }

    /// The next message, or `None` when nothing waits.
    fn take(&mut self) -> Option<LogMessage> {
        if self.lines.is_empty() {
            return self.end.take().map(|reason| LogMessage::End { reason });
        }
        let mut lines = Vec::new();
        let mut bytes = 0;
        while let Some(line) = self.lines.pop_front() {
            bytes += size(&line);
            self.bytes -= size(&line);
            lines.push(LogLineRecord {
                time: line.time,
                text: line.text,
                is_error: line.is_error,
            });
            if bytes >= MAX_MESSAGE_BYTES {
                break;
            }
        }
        let skipped = std::mem::take(&mut self.skipped);
        Some(LogMessage::Lines { skipped, lines })
    }
}

type Shared = Arc<Mutex<Held>>;

fn with<T>(held: &Shared, act: impl FnOnce(&mut Held) -> T) -> T {
    act(&mut held.lock().unwrap_or_else(PoisonError::into_inner))
}

async fn read(mut stream: LogStream, held: Shared, host: String) {
    let mut lines = Vec::new();
    let end = loop {
        let more = stream.read(&mut lines).await;
        with(&held, |held| {
            for line in lines.drain(..) {
                held.put(line);
            }
        });
        match more {
            Ok(true) => {}
            Ok(false) => break "The container stopped.".to_owned(),
            Err(ConnectorError::Decode(_)) => break format!("{host} sent something else."),
            Err(_) => break format!("The connection to {host} ended."),
        }
    };
    with(&held, |held| held.end = Some(end));
}

pub(super) async fn open(
    State(state): State<ConnectorsApiState>,
    Path((id, container_id)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiError> {
    // The body of a request cannot be shared between threads, so only the head is kept.
    let (mut parts, _) = request.into_parts();
    require_bearer(&state, &parts.headers)?;
    let Ok(place) = OPEN.try_acquire() else {
        return Err(ApiError::too_many_requests("Too many logs are open."));
    };
    let (host, client) = state.docker_host(&id)?;
    let number = |key| query_value(&parts.uri, key).and_then(|text| text.parse::<u32>().ok());
    let tail = number("tail").unwrap_or(DEFAULT_TAIL).min(MAX_LOG_TAIL);
    let ask = LogRequest {
        tail,
        since_unix: number("since").filter(|since| *since > 0).map(i64::from),
        follow: true,
    };
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rejection) => return Ok(rejection.into_response()),
    };
    let standing = parts.extensions.remove::<Standing>();
    let upgraded = ws
        .max_message_size(MAX_INCOMING_BYTES)
        .max_frame_size(MAX_INCOMING_BYTES)
        .on_upgrade(async move |socket| {
            let _place = place;
            let held = Arc::new(Mutex::new(Held::new(tail as usize + MAX_HELD_LINES)));
            // The refusal is a message on the socket, because a refused upgrade has no text.
            let stream = async {
                let details = inspect(&client, &host, &container_id).await?;
                let stream = client.container_logs(&details.id, details.tty, ask).await;
                let what = format!("read the log of {}", details.name);
                stream.map_err(|err| refusal(&host, &what, &err))
            };
            // Dropping the set at the end stops the reader.
            let mut reader = JoinSet::new();
            match stream.await {
                Ok(stream) => {
                    reader.spawn(read(stream, Arc::clone(&held), host));
                }
                Err(err) => with(&held, |held| held.end = Some(err.message().to_owned())),
            }
            send(socket, &held, standing).await;
        });
    Ok(upgraded)
}

async fn send(mut socket: WebSocket, held: &Shared, standing: Option<Standing>) {
    let mut recheck = tokio::time::interval(ACCESS_CHECK_INTERVAL);
    let mut turn = tokio::time::interval(SEND_EVERY);
    turn.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut ping = tokio::time::interval(PING_EVERY);
    loop {
        tokio::select! {
            _ = recheck.tick() => {
                if access_ended(&mut socket, standing.as_ref()).await {
                    return;
                }
            }
            _ = ping.tick() => {
                if !send_ws(&mut socket, Message::Ping(Bytes::new())).await {
                    return;
                }
            }
            _ = turn.tick() => {
                let Some(message) = with(held, Held::take) else { continue };
                let Ok(text) = serde_json::to_string(&message) else { continue };
                if !send_ws(&mut socket, Message::Text(Utf8Bytes::from(text))).await {
                    return;
                }
                if matches!(message, LogMessage::End { .. }) {
                    let _ = send_ws(&mut socket, Message::Close(None)).await;
                    return;
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use labtether_client_core::containers::LogMessage;
    use labtether_connector_docker::LogLine;

    use super::{Held, MAX_HELD_BYTES};

    /// Risk: a container that writes without a pause fills the memory of the Hub, or lines go
    /// missing without a word.
    #[test]
    fn heavy_output_is_bounded_and_what_is_left_out_is_counted() {
        let mut held = Held::new(1_000);
        for number in 0..50_000 {
            held.put(LogLine {
                time: String::new(),
                text: format!("{number} {}", "x".repeat(4_000)),
                is_error: false,
            });
        }
        assert!(held.bytes <= MAX_HELD_BYTES);
        held.end = Some("The container stopped.".to_owned());
        let (mut seen, mut left_out, mut last) = (0, 0, String::new());
        while let Some(message) = held.take() {
            match message {
                LogMessage::Lines { skipped, lines } => {
                    seen += lines.len() as u64;
                    left_out += skipped;
                    last = lines.last().expect("a line").text.clone();
                }
                LogMessage::End { reason } => assert_eq!(reason, "The container stopped."),
            }
        }
        assert_eq!(seen + left_out, 50_000);
        assert!(last.starts_with("49999 "), "the newest lines stay");
        assert_eq!(held.bytes, 0);
    }
}
