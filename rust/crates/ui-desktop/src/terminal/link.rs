//! One shell on a device, over the Hub. This runs on the thread that talks to the Hub, so a
//! program that writes a lot never holds up the window.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use labtether_ui_state::HubFailure;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc, watch};

use super::screen::{GridSize, Phase, Screen};
use crate::Clock;
use crate::live::Hub;
use crate::live_events::{Message, Socket};
use crate::tasks::time::{Instant, sleep, sleep_until, timeout};

/// The largest piece of input in one message. The Hub takes up to 64 KiB.
pub(super) const INPUT_PIECE: usize = 16 * 1024;
/// The size until the window has measured itself.
const FIRST_SIZE: GridSize = GridSize {
    columns: 80,
    rows: 24,
};
/// How many pieces wait for a device that does not read.
const INPUT_PIECES: usize = 64;
/// The window measures itself when it is drawn for the first time.
const FIRST_SIZE_WAIT: Duration = Duration::from_millis(500);
/// The Hub gives a device ten seconds to start a shell.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// While a person drags the edge of the window, the device hears of the size this often.
const RESIZE_PAUSE: Duration = Duration::from_millis(80);
const LOST: &str = "The connection to the Hub ended.";

/// Output goes in the screen in pieces of this size, and the window may draw between two.
const OUTPUT_PIECE: usize = 4 * 1024;

pub(super) const PHASE_CONNECTING: u8 = 0;
pub(super) const PHASE_OPEN: u8 = 1;
pub(super) const PHASE_ENDED: u8 = 2;

/// What the window and the thread share.
pub(crate) struct Shared {
    screen: Mutex<Screen>,
    /// Lock-free mirror of `screen.phase` so shell chrome renders without touching the screen lock.
    phase_code: AtomicU8,
    /// The window waits for the screen. Without this, a program that writes without end takes
    /// it again before the window wakes up.
    wanted: AtomicBool,
    /// The Hub keeps what is on the screen.
    pub is_recorded: AtomicBool,
    /// Wakes the window when there is something new to draw.
    pub changed: Notify,
}

impl Shared {
    pub fn new(screen: Screen) -> Self {
        let phase_code = match screen.phase {
            Phase::Connecting => PHASE_CONNECTING,
            Phase::Open => PHASE_OPEN,
            Phase::Ended { .. } => PHASE_ENDED,
        };
        Self {
            screen: Mutex::new(screen),
            phase_code: AtomicU8::new(phase_code),
            wanted: AtomicBool::new(false),
            is_recorded: AtomicBool::new(false),
            changed: Notify::new(),
        }
    }

    pub fn phase_code(&self) -> u8 {
        self.phase_code.load(Ordering::Acquire)
    }

    pub fn screen(&self) -> MutexGuard<'_, Screen> {
        self.wanted.store(true, Ordering::Release);
        let screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
        self.wanted.store(false, Ordering::Release);
        screen
    }

    /// Puts output on the screen. Returns when to look again, see [`Screen::feed`].
    pub fn feed(&self, bytes: &[u8]) -> Option<Instant> {
        let mut look_again = None;
        for piece in bytes.chunks(OUTPUT_PIECE) {
            while self.wanted.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            let mut screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
            look_again = screen.feed(piece);
        }
        self.changed.notify_one();
        look_again
    }

    pub(super) fn set_phase(&self, phase: Phase) {
        let code = match phase {
            Phase::Connecting => PHASE_CONNECTING,
            Phase::Open => PHASE_OPEN,
            Phase::Ended { .. } => PHASE_ENDED,
        };
        self.screen().phase = phase;
        self.phase_code.store(code, Ordering::Release);
    }

    fn enter(&self, phase: Phase) {
        self.set_phase(phase);
        self.changed.notify_one();
    }
}

/// What goes to the shell. It belongs to the tab and to nothing else: the window keeps a view
/// for some time after it was drawn last, and the shell must end when its tab closes.
pub(crate) struct Line {
    pub input: mpsc::Sender<Vec<u8>>,
    pub size: watch::Sender<GridSize>,
    pub send_break: mpsc::Sender<()>,
}

/// A terminal or console that a person opened. Dropping it ends the session.
pub struct TerminalRequest {
    pub(super) asset_id: String,
    pub(super) is_console: bool,
    pub(super) shared: Arc<Shared>,
    /// What is typed. It closes with the tab.
    pub(super) input: mpsc::Receiver<Vec<u8>>,
    pub(super) size: watch::Receiver<GridSize>,
    pub(super) breaks: mpsc::Receiver<()>,
}

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Control {
    Resize { cols: u16, rows: u16 },
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum News {
    Closed {
        reason: String,
    },
    #[serde(other)]
    Unknown,
}

impl TerminalRequest {
    /// Exposes the target ID and console flag to unit tests.
    #[cfg(test)]
    pub(crate) fn test_target(&self) -> (String, bool) {
        (self.asset_id.clone(), self.is_console)
    }

    /// A terminal on a device, and the line that keeps it open.
    pub(super) fn new(asset_id: String) -> (Self, Arc<Line>) {
        Self::build(asset_id, false)
    }

    /// An IPMI SOL or hardware serial console, and the line that keeps it open.
    pub(super) fn new_console(console_id: String) -> (Self, Arc<Line>) {
        Self::build(console_id, true)
    }

    fn build(asset_id: String, is_console: bool) -> (Self, Arc<Line>) {
        let (input, typed) = mpsc::channel(INPUT_PIECES);
        let (size, sizes) = watch::channel(FIRST_SIZE);
        let (send_break, breaks) = mpsc::channel(8);
        let screen = Screen::new(FIRST_SIZE, input.downgrade());
        let request = Self {
            asset_id,
            is_console,
            shared: Arc::new(Shared::new(screen)),
            input: typed,
            size: sizes,
            breaks,
        };
        (
            request,
            Arc::new(Line {
                input,
                size,
                send_break,
            }),
        )
    }

    /// Says why the terminal ended. Only the first reason counts.
    pub(crate) fn end(&self, reason: &str) {
        if !matches!(self.shared.screen().phase, Phase::Ended { .. }) {
            self.shared.enter(Phase::Ended {
                reason: reason.to_owned(),
                unix: Clock::system().now_unix(),
            });
        }
    }

    /// Opens the shell and stays until it ends or a person closes the tab.
    pub(crate) async fn run(mut self, hub: Hub) {
        // The first size, so that the shell does not start in one that is wrong.
        let _ = timeout(FIRST_SIZE_WAIT, self.size.changed()).await;
        let mut closed = self.size.clone();
        let opened = tokio::select! {
            opened = self.open(&hub) => opened,
            () = async { while closed.changed().await.is_ok() {} } => return,
        };
        let reason = match opened {
            Ok((socket, session_id)) => {
                self.shared.enter(Phase::Open);
                let (sender, receiver) = socket.split();
                let shared = Arc::clone(&self.shared);
                // Reading goes on while a large paste is on its way. Otherwise the app and the
                // Hub could wait for each other for ever.
                tokio::select! {
                    reason = read(receiver, &shared) => reason,
                    () = self.write(sender, &hub, &session_id) => LOST.to_owned(),
                }
            }
            Err(failure) => failure.message(hub.client.base_url().as_str()),
        };
        self.end(&reason);
    }

    async fn open(&self, hub: &Hub) -> Result<(Socket, String), HubFailure> {
        let GridSize { columns, rows } = *self.size.borrow();
        let session = if self.is_console {
            match timeout(
                OPEN_TIMEOUT,
                hub.client
                    .open_console_terminal(&self.asset_id, columns, rows),
            )
            .await
            {
                Ok(Ok(session)) => session,
                Ok(Err(error)) => return Err(hub.explain(&error).await),
                Err(_) => return Err(HubFailure::NoAnswer),
            }
        } else {
            match timeout(
                OPEN_TIMEOUT,
                hub.client.open_terminal(&self.asset_id, columns, rows),
            )
            .await
            {
                Ok(Ok(session)) => session,
                Ok(Err(error)) => return Err(hub.explain(&error).await),
                Err(_) => return Err(HubFailure::NoAnswer),
            }
        };
        let is_recorded = &self.shared.is_recorded;
        is_recorded.store(session.recorded, Ordering::Release);
        let session_id = session.session_id().to_owned();
        let sockets = hub.events.as_ref().ok_or(HubFailure::NoAnswer)?;
        let socket = sockets.open_at(&session.socket_path()).await;
        socket
            .map(|sock| (sock, session_id))
            .ok_or(HubFailure::NoAnswer)
    }

    /// Sends what a person types until the tab closes or the connection breaks.
    async fn write(&mut self, mut socket: SplitSink<Socket, Message>, hub: &Hub, session_id: &str) {
        let mut resize_at: Option<Instant> = Some(Instant::now());
        let mut sent_size = None;
        loop {
            let resize = async {
                match resize_at {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            let message = tokio::select! {
                input = self.input.recv() => match input {
                    Some(bytes) => Message::binary(bytes),
                    None => {
                        let _ = socket.send(Message::Close(None)).await;
                        return;
                    }
                },
                Some(()) = self.breaks.recv() => {
                    let _ = timeout(OPEN_TIMEOUT, hub.client.send_terminal_break(session_id)).await;
                    continue;
                }
                Ok(()) = self.size.changed() => {
                    resize_at.get_or_insert_with(|| Instant::now() + RESIZE_PAUSE);
                    continue;
                }
                () = resize => {
                    resize_at = None;
                    let size = *self.size.borrow_and_update();
                    if sent_size.replace(size) == Some(size) {
                        continue;
                    }
                    let GridSize { columns: cols, rows } = size;
                    match serde_json::to_string(&Control::Resize { cols, rows }) {
                        Ok(text) => Message::text(text),
                        Err(_) => continue,
                    }
                }
            };
            if socket.send(message).await.is_err() {
                // The reader finds out why.
                sleep(OPEN_TIMEOUT).await;
                return;
            }
        }
    }
}

impl Drop for TerminalRequest {
    /// The Hub was replaced, or there is none.
    fn drop(&mut self) {
        self.end(LOST);
    }
}

/// Feeds the screen until the shell ends. Returns why it did.
async fn read(mut socket: SplitStream<Socket>, shared: &Shared) -> String {
    let mut show_at: Option<Instant> = None;
    loop {
        let show = async {
            match show_at {
                Some(at) => sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let message = tokio::select! {
            message = socket.next() => message,
            () = show => {
                show_at = None;
                shared.screen().show_all();
                shared.changed.notify_one();
                continue;
            }
        };
        match message {
            Some(Ok(Message::Binary(bytes))) => {
                show_at = shared.feed(&bytes);
            }
            Some(Ok(Message::Text(text))) => {
                if let Ok(News::Closed { reason }) = serde_json::from_str(text.as_str()) {
                    return reason;
                }
            }
            Some(Ok(Message::Close(frame))) => {
                let reason = frame.map(|frame| frame.reason.as_str().to_owned());
                return reason
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or_else(|| LOST.to_owned());
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return LOST.to_owned(),
        }
    }
}
