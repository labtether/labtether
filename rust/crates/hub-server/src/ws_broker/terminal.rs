//! The open shells: who opened each one, on which agent connection it runs,
//! and the bytes on their way between the two.
//!
//! A shell belongs to one person, one agent connection and one socket. It ends
//! when any of them does. Output is never dropped, because a missing byte
//! garbles the screen; the agent waits instead, until the person's app has
//! taken what was sent before.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use data_encoding::BASE64;
use labtether_protocol::canonical_enrollment_asset_id;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

use super::{AgentSessionInfo, BrokerError, BrokerFrame, WRITE_TIMEOUT};
use crate::http_util::random_id;

/// Smallest permitted PTY width or height in cells.
pub const MIN_TERMINAL_DIMENSION: i64 = 1;
/// Largest permitted PTY width or height in cells.
pub const MAX_TERMINAL_DIMENSION: i64 = 1000;
/// Maximum byte length of one chunk of input or output.
pub const MAX_TERMINAL_CHUNK_BYTES: usize = 64 * 1024;
/// Open shells one person may have.
pub const MAX_TERMINALS_PER_PERSON: usize = 8;
/// Open shells on the whole Hub.
pub const MAX_TERMINALS: usize = 64;
/// The word an agent uses when it offers a terminal.
pub const TERMINAL_CAPABILITY: &str = "terminal";

/// Output that may be on its way to the person. The agent keeps to the same
/// number, so more than this means a broken agent.
const WINDOW_BYTES: usize = 256 * 1024;
/// Tells the agent about taken output in steps of this size.
const ACK_BYTES: usize = 32 * 1024;

const SHELL_ENDED: &str = "The shell ended.";
const AGENT_GONE: &str = "The device disconnected.";
const TOO_MUCH_OUTPUT: &str = "The device sent more output than allowed.";
/// What the agent says when the shell itself ended.
const AGENT_SHELL_EXITED: &str = "shell exited";
/// Longest reason copied from a device.
const MAX_REASON_CHARS: usize = 200;

/// PTY window dimensions in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    pub cols: i64,
    pub rows: i64,
}

impl TerminalSize {
    pub fn new(cols: i64, rows: i64) -> Result<Self, BrokerError> {
        let allowed = MIN_TERMINAL_DIMENSION..=MAX_TERMINAL_DIMENSION;
        if allowed.contains(&cols) && allowed.contains(&rows) {
            Ok(Self { cols, rows })
        } else {
            Err(BrokerError::InvalidTerminalSize)
        }
    }
}

/// What reaches the person's socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    Output(Vec<u8>),
    Closed { reason: String },
}

/// One open shell, for lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSessionInfo {
    pub session_id: String,
    pub asset_id: String,
    pub size: TerminalSize,
    pub is_recorded: bool,
}

/// Why no shell was opened or joined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TerminalRefusal {
    #[error("the device is not connected")]
    NotConnected,
    #[error("the device offers no terminal")]
    NotOffered,
    #[error("the person has too many open shells")]
    PersonFull,
    #[error("the Hub has too many open shells")]
    HubFull,
    /// Unknown, or someone else's. The two look the same from outside.
    #[error("there is no such shell")]
    Unknown,
    #[error("the shell is already on a screen")]
    InUse,
}

/// A shell that was asked for.
#[derive(Debug)]
pub struct OpeningTerminal {
    pub session_id: String,
    /// Resolves when the shell runs; fails when it ended before.
    pub started: oneshot::Receiver<()>,
    /// Resolves with the reason when the shell has ended.
    pub ended: oneshot::Receiver<String>,
}

struct Entry {
    owner: String,
    asset_id: String,
    agent_session: u64,
    size: TerminalSize,
    /// What the person was told, so that nobody is recorded without knowing.
    is_recorded: bool,
    /// Weak, so an open shell never holds a replaced agent connection.
    to_agent: mpsc::WeakSender<BrokerFrame>,
    /// Its length is bounded by [`WINDOW_BYTES`], counted in `on_the_way`.
    to_person: mpsc::UnboundedSender<TerminalEvent>,
    /// Taken by the one socket that shows this shell.
    output: Option<mpsc::UnboundedReceiver<TerminalEvent>>,
    on_the_way: usize,
    started: Option<oneshot::Sender<()>>,
    ended: oneshot::Sender<String>,
}

/// The open shells of this Hub.
#[derive(Default)]
pub struct TerminalSessionBroker {
    sessions: Mutex<HashMap<String, Entry>>,
}

impl TerminalSessionBroker {
    /// Asks the agent behind `connection` for a shell that belongs to `owner`.
    pub fn open(
        &self,
        owner: &str,
        connection: Option<(AgentSessionInfo, mpsc::WeakSender<BrokerFrame>)>,
        size: TerminalSize,
        is_recorded: bool,
    ) -> Result<OpeningTerminal, TerminalRefusal> {
        let (agent, to_agent) = connection.ok_or(TerminalRefusal::NotConnected)?;
        if !agent.capabilities.iter().any(|c| c == TERMINAL_CAPABILITY) {
            return Err(TerminalRefusal::NotOffered);
        }
        let session_id = random_id("term");
        let (to_person, output) = mpsc::unbounded_channel();
        let (started_tx, started) = oneshot::channel();
        let (ended_tx, ended) = oneshot::channel();
        let mut sessions = self.lock();
        if sessions.len() >= MAX_TERMINALS {
            return Err(TerminalRefusal::HubFull);
        }
        let own = sessions.values().filter(|entry| entry.owner == owner);
        if own.count() >= MAX_TERMINALS_PER_PERSON {
            return Err(TerminalRefusal::PersonFull);
        }
        let sent = to_agent.upgrade().is_some_and(|sender| {
            let start = BrokerFrame::TerminalStart {
                session_id: session_id.clone(),
                cols: size.cols,
                rows: size.rows,
            };
            sender.try_send(start).is_ok()
        });
        if !sent {
            return Err(TerminalRefusal::NotConnected);
        }
        sessions.insert(
            session_id.clone(),
            Entry {
                owner: owner.to_owned(),
                asset_id: canonical_enrollment_asset_id(&agent.asset_id),
                agent_session: agent.session_id,
                size,
                is_recorded,
                to_agent,
                to_person,
                output: Some(output),
                on_the_way: 0,
                started: Some(started_tx),
                ended: ended_tx,
            },
        );
        Ok(OpeningTerminal {
            session_id,
            started,
            ended,
        })
    }

    /// Puts a shell on the screen of the person who opened it. The shell ends
    /// when the returned value is dropped.
    pub fn attach(
        self: &Arc<Self>,
        session_id: &str,
        owner: &str,
    ) -> Result<AttachedTerminal, TerminalRefusal> {
        let mut sessions = self.lock();
        let entry = sessions
            .get_mut(session_id)
            .filter(|entry| entry.owner == owner)
            .ok_or(TerminalRefusal::Unknown)?;
        let output = entry.output.take().ok_or(TerminalRefusal::InUse)?;
        Ok(AttachedTerminal {
            broker: Arc::clone(self),
            session_id: session_id.to_owned(),
            to_record: entry
                .is_recorded
                .then(|| (entry.asset_id.clone(), entry.size)),
            to_agent: entry.to_agent.clone(),
            output,
            waiting: None,
            taken: 0,
            end_reason: "",
        })
    }

    /// Ends a shell no socket has joined.
    pub fn close_unattached(&self, session_id: &str, reason: &str) {
        let waiting = self
            .lock()
            .get(session_id)
            .is_some_and(|entry| entry.output.is_some());
        if waiting {
            self.close(session_id, reason);
        }
    }

    /// Ends a shell and tells its agent. Nothing happens when it ended before.
    pub fn close(&self, session_id: &str, reason: &str) -> bool {
        let Some(entry) = self.lock().remove(session_id) else {
            return false;
        };
        tell_agent_closed(&entry.to_agent, session_id, reason);
        entry.finish(reason);
        true
    }

    /// Ends every shell of an agent connection that is gone.
    pub(crate) fn close_for_agent(&self, agent_session: u64) {
        let ended: Vec<Entry> = {
            let mut sessions = self.lock();
            let gone: Vec<String> = sessions
                .iter()
                .filter(|(_, entry)| entry.agent_session == agent_session)
                .map(|(id, _)| id.clone())
                .collect();
            gone.iter().filter_map(|id| sessions.remove(id)).collect()
        };
        for entry in ended {
            entry.finish(AGENT_GONE);
        }
    }

    /// Takes a terminal frame from an agent. Frames for a shell of another
    /// connection count as frames for a shell that is not open.
    pub(crate) fn receive(
        &self,
        agent: &AgentSessionInfo,
        frame: BrokerFrame,
    ) -> Result<(), BrokerError> {
        match frame {
            BrokerFrame::TerminalStarted { session_id } => {
                let started = self
                    .lock()
                    .get_mut(&session_id)
                    .filter(|entry| entry.agent_session == agent.session_id)
                    .and_then(|entry| entry.started.take());
                if let Some(started) = started {
                    let _ = started.send(());
                }
                Ok(())
            }
            BrokerFrame::TerminalChunk { session_id, data } => {
                let bytes = decode_chunk(&data)?;
                let within = {
                    let mut sessions = self.lock();
                    let Some(entry) = sessions
                        .get_mut(&session_id)
                        .filter(|entry| entry.agent_session == agent.session_id)
                    else {
                        // The last output of a shell that was closed here.
                        return Ok(());
                    };
                    entry.on_the_way += bytes.len();
                    let within = entry.on_the_way <= WINDOW_BYTES;
                    if within {
                        let _ = entry.to_person.send(TerminalEvent::Output(bytes));
                    }
                    within
                };
                if !within {
                    self.close(&session_id, TOO_MUCH_OUTPUT);
                }
                Ok(())
            }
            BrokerFrame::TerminalClose { session_id, reason } => {
                let entry = {
                    let mut sessions = self.lock();
                    let own = sessions
                        .get(&session_id)
                        .is_some_and(|entry| entry.agent_session == agent.session_id);
                    own.then(|| sessions.remove(&session_id)).flatten()
                };
                if let Some(entry) = entry {
                    entry.finish(&plain_reason(&reason));
                }
                Ok(())
            }
            _ => Err(BrokerError::Protocol("unexpected client frame".to_owned())),
        }
    }

    /// The open shells of `owner`, sorted by id.
    pub fn list(&self, owner: &str) -> Vec<TerminalSessionInfo> {
        let mut sessions: Vec<TerminalSessionInfo> = self
            .lock()
            .iter()
            .filter(|(_, entry)| entry.owner == owner)
            .map(|(session_id, entry)| TerminalSessionInfo {
                session_id: session_id.clone(),
                asset_id: entry.asset_id.clone(),
                size: entry.size,
                is_recorded: entry.is_recorded,
            })
            .collect();
        sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        sessions
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Entry {
    fn finish(self, reason: &str) {
        let reason = reason.to_owned();
        let _ = self.to_person.send(TerminalEvent::Closed {
            reason: reason.clone(),
        });
        let _ = self.ended.send(reason);
    }
}

/// A shell on one socket.
pub struct AttachedTerminal {
    broker: Arc<TerminalSessionBroker>,
    session_id: String,
    /// The device and the size of the window, when this shell is recorded.
    pub to_record: Option<(String, TerminalSize)>,
    to_agent: mpsc::WeakSender<BrokerFrame>,
    output: mpsc::UnboundedReceiver<TerminalEvent>,
    /// Read ahead while joining output, given out next.
    waiting: Option<TerminalEvent>,
    taken: usize,
    end_reason: &'static str,
}

impl AttachedTerminal {
    /// The next event. Output that has piled up comes as one piece.
    pub async fn next(&mut self) -> Option<TerminalEvent> {
        let first = match self.waiting.take() {
            Some(event) => event,
            None => self.output.recv().await?,
        };
        let TerminalEvent::Output(mut bytes) = first else {
            return Some(first);
        };
        while let Ok(event) = self.output.try_recv() {
            match event {
                TerminalEvent::Output(more)
                    if bytes.len() + more.len() <= MAX_TERMINAL_CHUNK_BYTES =>
                {
                    bytes.extend_from_slice(&more);
                }
                other => {
                    self.waiting = Some(other);
                    break;
                }
            }
        }
        Some(TerminalEvent::Output(bytes))
    }

    /// The person's app has these bytes; the agent may send as many more.
    pub async fn took(&mut self, bytes: usize) -> bool {
        self.taken += bytes;
        if self.taken < ACK_BYTES {
            return true;
        }
        let taken = std::mem::take(&mut self.taken);
        if let Some(entry) = self.broker.lock().get_mut(&self.session_id) {
            entry.on_the_way = entry.on_the_way.saturating_sub(taken);
        }
        self.send(BrokerFrame::TerminalAck {
            session_id: self.session_id.clone(),
            bytes: taken as u64,
        })
        .await
    }

    /// Types `data`. It waits while the agent's queue is full; false when the
    /// agent is gone.
    pub async fn input(&self, data: &[u8]) -> bool {
        self.send(BrokerFrame::TerminalChunk {
            session_id: self.session_id.clone(),
            data: BASE64.encode(data),
        })
        .await
    }

    pub async fn resize(&self, size: TerminalSize) -> bool {
        if let Some(entry) = self.broker.lock().get_mut(&self.session_id) {
            entry.size = size;
        }
        self.send(BrokerFrame::TerminalResize {
            session_id: self.session_id.clone(),
            cols: size.cols,
            rows: size.rows,
        })
        .await
    }

    /// Ends the shell for `reason`, which goes in the audit log.
    pub fn end(mut self, reason: &'static str) {
        self.end_reason = reason;
    }

    async fn send(&self, frame: BrokerFrame) -> bool {
        let Some(sender) = self.to_agent.upgrade() else {
            return false;
        };
        sender.send_timeout(frame, WRITE_TIMEOUT).await.is_ok()
    }
}

impl Drop for AttachedTerminal {
    fn drop(&mut self) {
        let reason = match self.end_reason {
            "" => "The app disconnected.",
            reason => reason,
        };
        self.broker.close(&self.session_id, reason);
    }
}

/// Queues the close even when the agent's queue is full right now.
fn tell_agent_closed(to_agent: &mpsc::WeakSender<BrokerFrame>, session_id: &str, reason: &str) {
    let Some(sender) = to_agent.upgrade() else {
        return;
    };
    let frame = BrokerFrame::TerminalClose {
        session_id: session_id.to_owned(),
        reason: reason.to_owned(),
    };
    if let Err(mpsc::error::TrySendError::Full(frame)) = sender.try_send(frame)
        && let Ok(runtime) = tokio::runtime::Handle::try_current()
    {
        runtime.spawn(async move {
            let _ = sender.send_timeout(frame, WRITE_TIMEOUT).await;
        });
    }
}

fn decode_chunk(encoded: &str) -> Result<Vec<u8>, BrokerError> {
    // Reject oversized encoded chunks before allocating the decoded buffer.
    if encoded.len() > MAX_TERMINAL_CHUNK_BYTES.div_ceil(3) * 4 {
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

/// The agent's reason as a sentence.
fn plain_reason(reason: &str) -> String {
    if reason == AGENT_SHELL_EXITED || reason.trim().is_empty() {
        return SHELL_ENDED.to_owned();
    }
    let text: String = reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_REASON_CHARS)
        .collect();
    format!("The shell ended: {}.", text.trim().trim_end_matches('.'))
}
