//! Attached terminal handle and direct Hub-side byte-stream sink (used for IPMI SOL).

use std::sync::Arc;

use data_encoding::BASE64;
use tokio::sync::mpsc;

use super::terminal::{
    ACK_BYTES, AGENT_SHELL_EXITED, MAX_REASON_CHARS, MAX_TERMINAL_CHUNK_BYTES, SHELL_ENDED,
    TerminalEvent, TerminalSessionBroker, TerminalSize,
};
use super::{BrokerError, BrokerFrame, WRITE_TIMEOUT};

/// Channels for a Hub-side byte stream (such as IPMI 2.0 SOL over UDP) bridged into the
/// shared terminal WebSocket broker.
#[derive(Clone)]
pub struct DirectTerminalSink {
    pub input_tx: mpsc::Sender<Vec<u8>>,
    pub break_tx: mpsc::Sender<()>,
    pub close_tx: mpsc::Sender<String>,
}

#[derive(Clone)]
pub(super) enum TerminalSink {
    Agent(mpsc::WeakSender<BrokerFrame>),
    Direct(DirectTerminalSink),
}

impl TerminalSink {
    pub(super) fn tell_closed(&self, session_id: &str, reason: &str) {
        match self {
            Self::Agent(to_agent) => tell_agent_closed(to_agent, session_id, reason),
            Self::Direct(direct) => {
                let _ = direct.close_tx.try_send(reason.to_owned());
            }
        }
    }

    pub(super) fn send_break(&self, session_id: &str) -> bool {
        match self {
            Self::Agent(to_agent) => to_agent.upgrade().is_some_and(|sender| {
                sender
                    .try_send(BrokerFrame::TerminalBreak {
                        session_id: session_id.to_owned(),
                    })
                    .is_ok()
            }),
            Self::Direct(direct) => direct.break_tx.try_send(()).is_ok(),
        }
    }
}

/// A shell or console on one WebSocket.
pub struct AttachedTerminal {
    pub(super) broker: Arc<TerminalSessionBroker>,
    pub(super) session_id: String,
    /// The device and the size of the window, when this shell is recorded.
    pub to_record: Option<(String, TerminalSize)>,
    pub(super) sink: TerminalSink,
    pub(super) output: mpsc::UnboundedReceiver<TerminalEvent>,
    /// Read ahead while joining output, given out next.
    pub(super) waiting: Option<TerminalEvent>,
    pub(super) taken: usize,
    pub(super) end_reason: &'static str,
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

    /// The person's app has these bytes; the backend may send as many more.
    pub async fn took(&mut self, bytes: usize) -> bool {
        self.taken += bytes;
        if self.taken < ACK_BYTES {
            return true;
        }
        let taken = std::mem::take(&mut self.taken);
        self.broker.release_window(&self.session_id, taken);
        match &self.sink {
            TerminalSink::Agent(_) => {
                self.send_agent(BrokerFrame::TerminalAck {
                    session_id: self.session_id.clone(),
                    bytes: taken as u64,
                })
                .await
            }
            TerminalSink::Direct(_) => true,
        }
    }

    /// Sends input bytes to the backing shell or console.
    pub async fn input(&self, data: &[u8]) -> bool {
        match &self.sink {
            TerminalSink::Agent(_) => {
                self.send_agent(BrokerFrame::TerminalChunk {
                    session_id: self.session_id.clone(),
                    data: BASE64.encode(data),
                })
                .await
            }
            TerminalSink::Direct(direct) => direct
                .input_tx
                .send_timeout(data.to_vec(), WRITE_TIMEOUT)
                .await
                .is_ok(),
        }
    }

    pub async fn resize(&self, size: TerminalSize) -> bool {
        self.broker.set_size(&self.session_id, size);
        match &self.sink {
            TerminalSink::Agent(_) => {
                self.send_agent(BrokerFrame::TerminalResize {
                    session_id: self.session_id.clone(),
                    cols: size.cols,
                    rows: size.rows,
                })
                .await
            }
            TerminalSink::Direct(_) => true,
        }
    }

    /// Ends the shell for `reason`, which goes in the audit log.
    pub fn end(mut self, reason: &'static str) {
        self.end_reason = reason;
    }

    async fn send_agent(&self, frame: BrokerFrame) -> bool {
        let TerminalSink::Agent(to_agent) = &self.sink else {
            return false;
        };
        let Some(sender) = to_agent.upgrade() else {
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

pub(super) fn decode_chunk(encoded: &str) -> Result<Vec<u8>, BrokerError> {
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
pub(super) fn plain_reason(reason: &str) -> String {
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
