//! Shells for a v3 Hub: the frames of one connection on one side, the
//! [`TerminalManager`] on the other.
//!
//! A shell's output waits in the device until the person's app has taken what
//! was sent before, so a program that prints without end cannot fill the
//! memory of the Hub or hold up heartbeats.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use labtether_agent_core::ReplySink;
use labtether_agent_core::outbox::SendError;
use labtether_agent_core::v3_loop::{V3TerminalLink, V3Terminals};
use labtether_agent_core::ws_transport::AgentWsFrame;
#[cfg(unix)]
use labtether_agent_platform::process::current_user_account;
use labtether_agent_security::CommandPolicy;
use labtether_protocol::{
    MSG_TERMINAL_CLOSE, MSG_TERMINAL_CLOSED, MSG_TERMINAL_DATA, MSG_TERMINAL_RESIZE,
    MSG_TERMINAL_START, MSG_TERMINAL_STARTED, Message, TerminalCloseData, TerminalDataPayload,
    TerminalResizeData, TerminalStartData, TerminalStartedData,
};
use serde::Serialize;
use tokio::sync::mpsc;

use super::TerminalManager;
use super::session::detect_shell;

/// Output of one shell that may be on its way to the person. The Hub ends a
/// shell that sends more.
const WINDOW_BYTES: u64 = 256 * 1024;

/// Opens shells under the device's command rules.
pub struct HubTerminals {
    policy: Arc<CommandPolicy>,
    shell_env: Vec<(String, String)>,
    /// The device has one connection at a time, and every shell a name of its own.
    windows: Arc<Windows>,
}

impl HubTerminals {
    /// `None` when the rules allow no shell or the machine has no terminals.
    pub fn new(policy: Arc<CommandPolicy>) -> Option<Self> {
        let shell = detect_shell(&policy);
        policy.offers_pty(&shell).then(|| Self {
            shell_env: shell_env(&policy, &shell),
            windows: Arc::default(),
            policy,
        })
    }
}

impl V3Terminals for HubTerminals {
    fn connect(&self, frames: mpsc::Sender<AgentWsFrame>) -> Box<dyn V3TerminalLink> {
        Box::new(HubLink {
            manager: TerminalManager::with_tmux_env(
                Arc::clone(&self.policy),
                self.shell_env.clone(),
            ),
            sink: HubSink {
                frames,
                windows: Arc::clone(&self.windows),
            },
        })
    }

    fn open(&self) -> usize {
        self.windows.lock().len()
    }
}

/// What a login gives a shell and a system service does not have.
fn shell_env(policy: &CommandPolicy, shell: &str) -> Vec<(String, String)> {
    #[cfg(unix)]
    {
        let (user, home) = current_user_account();
        let home = home.map(|home| home.to_string_lossy().into_owned());
        let known = policy.child_env();
        let has = |name: &str| {
            known
                .iter()
                .any(|(key, value)| key == name && !value.is_empty())
        };
        let mut env = vec![("COLORTERM".to_owned(), "truecolor".to_owned())];
        let mut add = |name: &str, value: &str| {
            if !value.is_empty() && !has(name) {
                env.push((name.to_owned(), value.to_owned()));
            }
        };
        add("HOME", home.as_deref().unwrap_or_default());
        add("USER", &user);
        add("LOGNAME", &user);
        add("SHELL", shell);
        if !has("LC_ALL") && !has("LC_CTYPE") {
            add("LANG", "C.UTF-8");
        }
        env
    }
    #[cfg(not(unix))]
    {
        let _ = (policy, shell);
        vec![("COLORTERM".to_owned(), "truecolor".to_owned())]
    }
}

struct HubLink {
    manager: TerminalManager,
    sink: HubSink,
}

impl HubLink {
    fn message<T: Serialize>(kind: &str, session_id: &str, data: &T) -> Option<Message> {
        Message::with_data(kind, session_id, data).ok()
    }

    fn start(
        &self,
        session_id: String,
        cols: i64,
        rows: i64,
        serial_device: Option<String>,
        baud_rate: Option<u32>,
    ) {
        let request = TerminalStartData {
            session_id: session_id.clone(),
            cols,
            rows,
            serial_device: serial_device.unwrap_or_default(),
            baud_rate: baud_rate.unwrap_or(0),
            ..TerminalStartData::default()
        };
        let Some(message) = Self::message(MSG_TERMINAL_START, &session_id, &request) else {
            return;
        };
        if let Some((request, cancel)) = self.manager.reserve_start(&message, &self.sink) {
            self.sink.windows.open(&session_id);
            self.manager
                .launch_reserved(request, cancel, self.sink.to_arc());
        }
    }
}

impl V3TerminalLink for HubLink {
    fn receive(&self, frame: AgentWsFrame) {
        match frame {
            AgentWsFrame::TerminalStart {
                session_id,
                cols,
                rows,
                serial_device,
                baud_rate,
            } => self.start(session_id, cols, rows, serial_device, baud_rate),
            AgentWsFrame::TerminalBreak { session_id } => {
                self.manager.handle_break(&session_id);
            }
            AgentWsFrame::TerminalChunk { session_id, data } => {
                let id = session_id.clone();
                let data = TerminalDataPayload { session_id, data };
                if let Some(message) = Self::message(MSG_TERMINAL_DATA, &id, &data) {
                    self.manager.handle_data(&message);
                }
            }
            AgentWsFrame::TerminalResize {
                session_id,
                cols,
                rows,
            } => {
                let id = session_id.clone();
                let data = TerminalResizeData {
                    session_id,
                    cols,
                    rows,
                };
                if let Some(message) = Self::message(MSG_TERMINAL_RESIZE, &id, &data) {
                    self.manager.handle_resize(&message);
                }
            }
            AgentWsFrame::TerminalAck { session_id, bytes } => {
                self.sink.windows.taken(&session_id, bytes);
            }
            AgentWsFrame::TerminalClose { session_id, reason } => {
                let id = session_id.clone();
                // Before the shell ends: its output may be waiting here.
                self.sink.windows.close(&id);
                let data = TerminalCloseData { session_id, reason };
                if let Some(message) = Self::message(MSG_TERMINAL_CLOSE, &id, &data) {
                    self.manager.handle_close(&message);
                }
            }
            _ => {}
        }
    }
}

impl Drop for HubLink {
    fn drop(&mut self) {
        self.sink.windows.close_all();
        self.manager.close_all();
    }
}

/// How much output each open shell has on its way.
#[derive(Default)]
struct Windows {
    sent: Mutex<HashMap<String, u64>>,
    changed: Condvar,
}

impl Windows {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, u64>> {
        self.sent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn open(&self, session_id: &str) {
        self.lock().insert(session_id.to_owned(), 0);
    }

    fn close(&self, session_id: &str) {
        self.lock().remove(session_id);
        self.changed.notify_all();
    }

    fn close_all(&self) {
        self.lock().clear();
        self.changed.notify_all();
    }

    fn taken(&self, session_id: &str, bytes: u64) {
        if let Some(sent) = self.lock().get_mut(session_id) {
            *sent = sent.saturating_sub(bytes);
        }
        self.changed.notify_all();
    }

    fn is_open(&self, session_id: &str) -> bool {
        self.lock().contains_key(session_id)
    }

    /// Waits for room for `bytes` more. False once the shell was closed.
    fn reserve(&self, session_id: &str, bytes: u64) -> bool {
        let mut windows = self.lock();
        loop {
            match windows.get_mut(session_id) {
                None => return false,
                Some(sent) if *sent + bytes <= WINDOW_BYTES => {
                    *sent += bytes;
                    return true;
                }
                Some(_) => {}
            }
            windows = self
                .changed
                .wait(windows)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

/// The exact number of bytes in a padded base64 text. The Hub counts the same
/// ones, so the two never drift apart.
fn decoded_len(data: &str) -> u64 {
    let padding = data.bytes().rev().take_while(|byte| *byte == b'=').count();
    (data.len() / 4 * 3).saturating_sub(padding) as u64
}

/// Turns what the [`TerminalManager`] says into frames for the Hub. Its
/// `send` waits, on the shell's own thread.
#[derive(Clone)]
struct HubSink {
    frames: mpsc::Sender<AgentWsFrame>,
    windows: Arc<Windows>,
}

impl HubSink {
    fn frame(message: &Message) -> Option<AgentWsFrame> {
        match message.r#type.as_str() {
            MSG_TERMINAL_STARTED => {
                let data: TerminalStartedData = message.decode().ok()?;
                Some(AgentWsFrame::TerminalStarted {
                    session_id: data.session_id,
                })
            }
            MSG_TERMINAL_DATA => {
                let data: TerminalDataPayload = message.decode().ok()?;
                Some(AgentWsFrame::TerminalChunk {
                    session_id: data.session_id,
                    data: data.data,
                })
            }
            MSG_TERMINAL_CLOSED => {
                let data: TerminalCloseData = message.decode().ok()?;
                Some(AgentWsFrame::TerminalClose {
                    session_id: data.session_id,
                    reason: data.reason,
                })
            }
            _ => None,
        }
    }
}

impl ReplySink for HubSink {
    fn send(&self, message: &Message) -> Result<(), SendError> {
        let frame = Self::frame(message).ok_or(SendError::Encode)?;
        match &frame {
            AgentWsFrame::TerminalChunk { session_id, data } => {
                if !self.windows.reserve(session_id, decoded_len(data)) {
                    return Err(SendError::Closed);
                }
            }
            AgentWsFrame::TerminalClose { session_id, .. } => self.windows.close(session_id),
            AgentWsFrame::TerminalStarted { session_id } if !self.windows.is_open(session_id) => {
                return Err(SendError::Closed);
            }
            _ => {}
        }
        self.frames
            .blocking_send(frame)
            .map_err(|_| SendError::Closed)
    }

    fn try_send(&self, message: &Message) -> Result<(), SendError> {
        let frame = Self::frame(message).ok_or(SendError::Encode)?;
        self.frames.try_send(frame).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => SendError::Full,
            mpsc::error::TrySendError::Closed(_) => SendError::Closed,
        })
    }

    fn is_closed(&self) -> bool {
        self.frames.is_closed()
    }

    fn to_arc(&self) -> Arc<dyn ReplySink> {
        Arc::new(self.clone())
    }
}

#[cfg(all(test, unix))]
mod tests;
