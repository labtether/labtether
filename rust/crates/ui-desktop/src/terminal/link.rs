//! One shell on a device, over the Hub. This runs on the thread that talks to the Hub, so a
//! program that writes a lot never holds up the window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use labtether_ui_state::HubFailure;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use tokio_tungstenite::tungstenite::Message;

use super::screen::{GridSize, Phase, Screen};
use crate::Clock;
use crate::live::Hub;
use crate::live_events::Socket;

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

/// What the window and the thread share.
pub(crate) struct Shared {
    screen: Mutex<Screen>,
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
        Self {
            screen: Mutex::new(screen),
            wanted: AtomicBool::new(false),
            is_recorded: AtomicBool::new(false),
            changed: Notify::new(),
        }
    }

    pub fn screen(&self) -> MutexGuard<'_, Screen> {
        self.wanted.store(true, Ordering::Release);
        let screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
        self.wanted.store(false, Ordering::Release);
        screen
    }

    /// Puts output on the screen. Returns when to look again, see [`Screen::feed`].
    pub fn feed(&self, bytes: &[u8]) -> Option<std::time::Instant> {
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

    fn enter(&self, phase: Phase) {
        self.screen().phase = phase;
        self.changed.notify_one();
    }
}

/// What goes to the shell. It belongs to the tab and to nothing else: the window keeps a view
/// for some time after it was drawn last, and the shell must end when its tab closes.
pub(crate) struct Line {
    pub input: mpsc::Sender<Vec<u8>>,
    pub size: watch::Sender<GridSize>,
}

/// A terminal that a person opened. Dropping it ends the terminal.
pub struct TerminalRequest {
    pub(super) asset_id: String,
    pub(super) shared: Arc<Shared>,
    /// What is typed. It closes with the tab.
    pub(super) input: mpsc::Receiver<Vec<u8>>,
    pub(super) size: watch::Receiver<GridSize>,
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
    /// A terminal on a device, and the line that keeps it open.
    pub(super) fn new(asset_id: String) -> (Self, Arc<Line>) {
        let (input, typed) = mpsc::channel(INPUT_PIECES);
        let (size, sizes) = watch::channel(FIRST_SIZE);
        let screen = Screen::new(FIRST_SIZE, input.downgrade());
        let request = Self {
            asset_id,
            shared: Arc::new(Shared::new(screen)),
            input: typed,
            size: sizes,
        };
        (request, Arc::new(Line { input, size }))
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
            Ok(socket) => {
                self.shared.enter(Phase::Open);
                let (sender, receiver) = socket.split();
                let shared = Arc::clone(&self.shared);
                // Reading goes on while a large paste is on its way. Otherwise the app and the
                // Hub could wait for each other for ever.
                tokio::select! {
                    reason = read(receiver, &shared) => reason,
                    () = self.write(sender) => LOST.to_owned(),
                }
            }
            Err(failure) => failure.message(hub.client.base_url().as_str()),
        };
        self.end(&reason);
    }

    async fn open(&self, hub: &Hub) -> Result<Socket, HubFailure> {
        let GridSize { columns, rows } = *self.size.borrow();
        let call = hub.client.open_terminal(&self.asset_id, columns, rows);
        let session = match timeout(OPEN_TIMEOUT, call).await {
            Ok(Ok(session)) => session,
            Ok(Err(error)) => return Err(hub.explain(&error).await),
            Err(_) => return Err(HubFailure::NoAnswer),
        };
        let is_recorded = &self.shared.is_recorded;
        is_recorded.store(session.recorded, Ordering::Release);
        let sockets = hub.events.as_ref().ok_or(HubFailure::NoAnswer)?;
        let socket = sockets.open_at(&session.socket_path()).await;
        socket.ok_or(HubFailure::NoAnswer)
    }

    /// Sends what a person types until the tab closes or the connection breaks.
    async fn write(&mut self, mut socket: SplitSink<Socket, Message>) {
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
                    Some(bytes) => Message::Binary(bytes.into()),
                    None => {
                        let _ = socket.send(Message::Close(None)).await;
                        return;
                    }
                },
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
                        Ok(text) => Message::Text(text.into()),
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
                show_at = shared.feed(&bytes).map(Instant::from_std);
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
