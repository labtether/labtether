//! Bounded PTY session broker for interactive terminal input, output, resize, and close.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use labtether_protocol::canonical_enrollment_asset_id;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};

use super::BrokerError;

/// Default bounded stdin queue depth per terminal session.
pub const DEFAULT_TERMINAL_INPUT_CAPACITY: usize = 64;
/// Default bounded stdout/event ring depth per terminal session.
pub const DEFAULT_TERMINAL_OUTPUT_CAPACITY: usize = 128;
/// Smallest permitted PTY width or height in cells.
pub const MIN_TERMINAL_DIMENSION: i64 = 1;
/// Largest permitted PTY width or height in cells.
pub const MAX_TERMINAL_DIMENSION: i64 = 1000;
/// Maximum byte length of one stdin or stdout chunk.
pub const MAX_TERMINAL_CHUNK_BYTES: usize = 64 * 1024;

/// PTY window dimensions in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    pub cols: i64,
    pub rows: i64,
}

/// Output and lifecycle events fanned out to terminal subscribers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TerminalEvent {
    Output { data: Vec<u8> },
    Resized { cols: i64, rows: i64 },
    Closed { reason: String },
}

/// Snapshot metadata for an active interactive terminal session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSessionInfo {
    pub session_id: String,
    pub asset_id: String,
    pub size: TerminalSize,
}

/// Channel endpoints returned when opening a new terminal session.
#[derive(Debug)]
pub struct TerminalSessionHandle {
    pub session_id: String,
    pub asset_id: String,
    pub size: TerminalSize,
    pub input_rx: mpsc::Receiver<Vec<u8>>,
    pub output_rx: broadcast::Receiver<TerminalEvent>,
}

struct TerminalEntry {
    asset_id: String,
    size: TerminalSize,
    input_tx: mpsc::Sender<Vec<u8>>,
    output_tx: broadcast::Sender<TerminalEvent>,
}

/// Tracks active interactive terminal sessions with bounded input and output channels.
pub struct TerminalSessionBroker {
    sessions: Mutex<HashMap<String, TerminalEntry>>,
    input_capacity: usize,
    output_capacity: usize,
}

impl Default for TerminalSessionBroker {
    fn default() -> Self {
        Self::new(
            DEFAULT_TERMINAL_INPUT_CAPACITY,
            DEFAULT_TERMINAL_OUTPUT_CAPACITY,
        )
    }
}

impl TerminalSessionBroker {
    /// Creates a broker with explicit bounded input and output channel capacities.
    pub fn new(input_capacity: usize, output_capacity: usize) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            input_capacity: input_capacity.max(1),
            output_capacity: output_capacity.max(1),
        }
    }

    /// Opens a new bounded terminal session bound to `asset_id`.
    pub fn open_session(
        &self,
        session_id: impl Into<String>,
        asset_id: impl Into<String>,
        cols: i64,
        rows: i64,
    ) -> Result<TerminalSessionHandle, BrokerError> {
        let session_id = normalize_session_id(&session_id.into())?;
        let asset_id = canonical_enrollment_asset_id(&asset_id.into());
        if asset_id.is_empty() {
            return Err(BrokerError::InvalidAsset);
        }
        let size = validate_size(cols, rows)?;

        let (input_tx, input_rx) = mpsc::channel(self.input_capacity);
        let (output_tx, output_rx) = broadcast::channel(self.output_capacity);

        let mut guard = self.lock_sessions();
        if guard.contains_key(&session_id) {
            return Err(BrokerError::DuplicateSession(session_id));
        }
        guard.insert(
            session_id.clone(),
            TerminalEntry {
                asset_id: asset_id.clone(),
                size,
                input_tx,
                output_tx,
            },
        );
        Ok(TerminalSessionHandle {
            session_id,
            asset_id,
            size,
            input_rx,
            output_rx,
        })
    }

    /// Subscribes an additional viewer to a session's output and lifecycle events.
    pub fn subscribe_output(
        &self,
        session_id: &str,
    ) -> Result<broadcast::Receiver<TerminalEvent>, BrokerError> {
        let guard = self.lock_sessions();
        let entry = guard
            .get(session_id)
            .ok_or_else(|| BrokerError::SessionNotFound(session_id.to_owned()))?;
        Ok(entry.output_tx.subscribe())
    }

    /// Enqueues a stdin chunk without blocking if the session input buffer is full.
    pub fn send_input(&self, session_id: &str, data: Vec<u8>) -> Result<(), BrokerError> {
        if data.len() > MAX_TERMINAL_CHUNK_BYTES {
            return Err(BrokerError::PayloadTooLarge);
        }
        let input_tx = {
            let guard = self.lock_sessions();
            guard
                .get(session_id)
                .map(|entry| entry.input_tx.clone())
                .ok_or_else(|| BrokerError::SessionNotFound(session_id.to_owned()))?
        };
        input_tx.try_send(data).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => BrokerError::QueueFull,
            mpsc::error::TrySendError::Closed(_) => {
                BrokerError::SessionClosed(session_id.to_owned())
            }
        })
    }

    /// Broadcasts a stdout chunk to all subscribers of `session_id`.
    pub fn broadcast_output(&self, session_id: &str, data: Vec<u8>) -> Result<usize, BrokerError> {
        self.broadcast_output_inner(session_id, None, data)
    }

    /// Broadcasts stdout only when `session_id` belongs to `asset_id`.
    pub(crate) fn broadcast_output_for_asset(
        &self,
        asset_id: &str,
        session_id: &str,
        data: Vec<u8>,
    ) -> Result<usize, BrokerError> {
        self.broadcast_output_inner(session_id, Some(asset_id), data)
    }

    fn broadcast_output_inner(
        &self,
        session_id: &str,
        expected_asset: Option<&str>,
        data: Vec<u8>,
    ) -> Result<usize, BrokerError> {
        if data.len() > MAX_TERMINAL_CHUNK_BYTES {
            return Err(BrokerError::PayloadTooLarge);
        }
        let output_tx = {
            let guard = self.lock_sessions();
            let entry = guard
                .get(session_id)
                .ok_or_else(|| BrokerError::SessionNotFound(session_id.to_owned()))?;
            verify_owner(entry, session_id, expected_asset)?;
            entry.output_tx.clone()
        };
        Ok(output_tx.send(TerminalEvent::Output { data }).unwrap_or(0))
    }

    /// Updates a session's tracked PTY size and notifies all output subscribers.
    pub fn resize(
        &self,
        session_id: &str,
        cols: i64,
        rows: i64,
    ) -> Result<TerminalSize, BrokerError> {
        self.resize_inner(session_id, None, cols, rows)
    }

    /// Resizes a session only when `session_id` belongs to `asset_id`.
    pub(crate) fn resize_for_asset(
        &self,
        asset_id: &str,
        session_id: &str,
        cols: i64,
        rows: i64,
    ) -> Result<TerminalSize, BrokerError> {
        self.resize_inner(session_id, Some(asset_id), cols, rows)
    }

    fn resize_inner(
        &self,
        session_id: &str,
        expected_asset: Option<&str>,
        cols: i64,
        rows: i64,
    ) -> Result<TerminalSize, BrokerError> {
        let size = validate_size(cols, rows)?;
        let output_tx = {
            let mut guard = self.lock_sessions();
            let entry = guard
                .get_mut(session_id)
                .ok_or_else(|| BrokerError::SessionNotFound(session_id.to_owned()))?;
            verify_owner(entry, session_id, expected_asset)?;
            entry.size = size;
            entry.output_tx.clone()
        };
        let _ = output_tx.send(TerminalEvent::Resized {
            cols: size.cols,
            rows: size.rows,
        });
        Ok(size)
    }

    /// Closes a session, drops its input channel, and notifies subscribers.
    pub fn close_session(&self, session_id: &str, reason: impl Into<String>) -> bool {
        let removed = self.lock_sessions().remove(session_id);
        if let Some(entry) = removed {
            let _ = entry.output_tx.send(TerminalEvent::Closed {
                reason: reason.into(),
            });
            true
        } else {
            false
        }
    }

    /// Closes a session only when `session_id` belongs to `asset_id`.
    pub(crate) fn close_session_for_asset(
        &self,
        asset_id: &str,
        session_id: &str,
        reason: impl Into<String>,
    ) -> Result<bool, BrokerError> {
        let removed = {
            let mut guard = self.lock_sessions();
            let Some(entry) = guard.get(session_id) else {
                return Ok(false);
            };
            verify_owner(entry, session_id, Some(asset_id))?;
            guard.remove(session_id)
        };
        if let Some(entry) = removed {
            let _ = entry.output_tx.send(TerminalEvent::Closed {
                reason: reason.into(),
            });
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Returns the current PTY dimensions for an active session.
    pub fn session_size(&self, session_id: &str) -> Option<TerminalSize> {
        self.lock_sessions().get(session_id).map(|entry| entry.size)
    }

    /// Lists active terminal sessions sorted deterministically by session ID.
    pub fn list_sessions(&self) -> Vec<TerminalSessionInfo> {
        let mut sessions: Vec<TerminalSessionInfo> = self
            .lock_sessions()
            .iter()
            .map(|(session_id, entry)| TerminalSessionInfo {
                session_id: session_id.clone(),
                asset_id: entry.asset_id.clone(),
                size: entry.size,
            })
            .collect();
        sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        sessions
    }

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, TerminalEntry>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn normalize_session_id(raw: &str) -> Result<String, BrokerError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Err(BrokerError::InvalidSessionId)
    } else {
        Ok(trimmed.to_owned())
    }
}

fn validate_size(cols: i64, rows: i64) -> Result<TerminalSize, BrokerError> {
    if !(MIN_TERMINAL_DIMENSION..=MAX_TERMINAL_DIMENSION).contains(&cols)
        || !(MIN_TERMINAL_DIMENSION..=MAX_TERMINAL_DIMENSION).contains(&rows)
    {
        return Err(BrokerError::InvalidTerminalSize);
    }
    Ok(TerminalSize { cols, rows })
}

fn verify_owner(
    entry: &TerminalEntry,
    session_id: &str,
    expected_asset: Option<&str>,
) -> Result<(), BrokerError> {
    if let Some(asset_id) = expected_asset
        && entry.asset_id != asset_id
    {
        return Err(BrokerError::SessionOwnershipMismatch {
            session_id: session_id.to_owned(),
            asset_id: asset_id.to_owned(),
        });
    }
    Ok(())
}
