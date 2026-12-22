//! The place where a device's shells join the connection to the Hub.
//!
//! The loop passes terminal frames in both directions and knows nothing about
//! shells. A [`V3TerminalLink`] lives as long as one connection: dropping it
//! ends every shell it opened.

use std::sync::Arc;

use tokio::sync::mpsc;

use super::V3CommandExecutor;
use crate::ws_transport::AgentWsFrame;

/// Frames that wait for the connection, for all shells together. Each holds
/// one read of a terminal, 4 KiB.
const OUTPUT_FRAMES: usize = 64;

/// Opens shells for the Hub.
pub trait V3Terminals: Send + Sync + 'static {
    /// Begins a connection. Everything the shells say goes to `frames`.
    fn connect(&self, frames: mpsc::Sender<AgentWsFrame>) -> Box<dyn V3TerminalLink>;

    /// How many shells are open now.
    fn open(&self) -> usize;
}

/// The shells of one connection. Dropping it ends them.
pub trait V3TerminalLink: Send {
    /// Takes a terminal frame from the Hub. It runs on the connection's own
    /// task, so it must not wait.
    fn receive(&self, frame: AgentWsFrame);
}

/// The link and its output, for the time of one connection.
pub(super) struct Shells {
    link: Option<Box<dyn V3TerminalLink>>,
    frames: mpsc::Receiver<AgentWsFrame>,
}

impl Shells {
    pub(super) fn connect(executor: &Arc<dyn V3CommandExecutor>) -> Self {
        let (sender, frames) = mpsc::channel(OUTPUT_FRAMES);
        Self {
            link: executor.terminals().map(|shells| shells.connect(sender)),
            frames,
        }
    }

    pub(super) fn is_offered(&self) -> bool {
        self.link.is_some()
    }

    pub(super) async fn next(&mut self) -> Option<AgentWsFrame> {
        self.frames.recv().await
    }

    pub(super) fn receive(&self, frame: AgentWsFrame) {
        if let Some(link) = &self.link {
            link.receive(frame);
        }
    }

    /// Ends every shell now.
    pub(super) fn end(&mut self) {
        self.link = None;
    }
}
