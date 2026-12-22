//! The connection behind an open screen. It has a thread of its own, so that neither the
//! picture nor the lists of the Hub wait for each other.

use std::thread;
use std::time::Duration;

use futures_util::stream::SplitStream;
use futures_util::{SinkExt, StreamExt};
use http::HeaderValue;
use labtether_client_core::remote_view::{REMOTE_VIEW_PATH, TICKET_HEADER};
use labtether_rfb::{
    Client, Event, KeyPress, Mode, PointerKind, Rect, RfbError, TextProblem, Tile,
};
use tokio::runtime::Builder;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_tungstenite::tungstenite::Message;

use crate::LiveHubConfig;
use crate::live::{Hub, REQUEST_TIMEOUT};
use crate::live_events::Socket;

/// From the ticket to the first word of the picture. The Hub gives the device 15 seconds.
const SIGN_IN_TIME: Duration = Duration::from_secs(30);
/// Somebody at the device has 45 seconds to allow it.
const ANSWER_TIME: Duration = Duration::from_secs(60);
/// The Hub sends a ping every 20 seconds.
const SILENCE: Duration = Duration::from_secs(65);
const CLOSE_TIME: Duration = Duration::from_secs(2);
/// The Hub takes messages of up to 256 KiB.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// What the person does.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Command {
    Press(KeyPress),
    /// `buttons` as in [`Client::point`].
    Point {
        buttons: u8,
        x: u32,
        y: u32,
    },
    Clipboard(String),
    /// One part of the screen, or all of it. The rest is not sent any more.
    LookAt(Option<Rect>),
    /// The last picture is on the screen of the person, so there may be a next one.
    Drawn,
}

pub(super) enum Update {
    /// Signed in. From here on a recording has everything that is on the screen.
    Ready {
        is_recorded: bool,
    },
    /// The parts of the screen that changed, and its size.
    Picture {
        tiles: Vec<Tile>,
        width: u32,
        height: u32,
    },
    /// Where each monitor lies on the screen.
    Monitors(Vec<Rect>),
    Pointer(PointerKind),
    /// Text that was copied on the device.
    Clipboard(String),
    /// What became of a [`Command::Clipboard`].
    Copied(Result<(), TextProblem>),
    /// Nothing comes after this.
    Ended(End),
}

/// Why there is no screen, in words for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum End {
    /// Another password may help.
    Password(String),
    Failed(String),
}

impl From<RfbError> for End {
    fn from(error: RfbError) -> Self {
        let words = error.to_string();
        match error {
            RfbError::PasswordNeeded | RfbError::WrongPassword => Self::Password(words),
            _ => Self::Failed(words),
        }
    }
}

pub(super) fn lost() -> End {
    End::Failed("The connection to the Hub was lost.".to_owned())
}

/// Whose screen to open, and how.
pub(super) struct Wanted {
    pub hub: LiveHubConfig,
    pub asset_id: String,
    pub mode: Mode,
    pub password: Option<String>,
}

/// Dropping it ends the connection.
pub(super) struct Connection {
    commands: UnboundedSender<Command>,
}

impl Connection {
    pub fn start(wanted: Wanted) -> (Self, UnboundedReceiver<Update>) {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (updates, update_rx) = mpsc::unbounded_channel();
        // Without a thread the channel closes, which reads as a lost connection.
        let _ = thread::Builder::new()
            .name("labtether-screen".to_owned())
            .spawn(move || run(wanted, command_rx, &updates));
        (Self { commands }, update_rx)
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

fn run(wanted: Wanted, commands: UnboundedReceiver<Command>, updates: &UnboundedSender<Update>) {
    let Ok(runtime) = Builder::new_current_thread().enable_all().build() else {
        let _ = updates.send(Update::Ended(lost()));
        return;
    };
    runtime.block_on(async {
        let socket = tokio::select! {
            socket = reach_hub(&wanted) => socket,
            () = updates.closed() => return,
        };
        let end = match socket {
            Ok((socket, is_recorded)) => show(socket, is_recorded, wanted, commands, updates).await,
            Err(end) => Some(end),
        };
        if let Some(end) = end {
            let _ = updates.send(Update::Ended(end));
        }
    });
}

/// Gets a ticket for the device and opens the WebSocket with it. Also says whether the Hub
/// records the screen.
async fn reach_hub(wanted: &Wanted) -> Result<(Socket, bool), End> {
    let address = &wanted.hub.hub_url;
    let failed = |failure: labtether_ui_state::HubFailure| End::Failed(failure.message(address));
    let hub = Hub::known(&wanted.hub).map_err(failed)?;
    let control = wanted.mode == Mode::Control;
    let ask = hub.client.ask_for_screen(&wanted.asset_id, control);
    let ticket = match timeout(REQUEST_TIMEOUT, ask).await {
        Ok(Ok(ticket)) => ticket,
        Ok(Err(error)) => return Err(failed(hub.explain(&error).await)),
        Err(_) => return Err(lost()),
    };
    let is_recorded = ticket.recorded;
    let ticket = HeaderValue::from_str(&ticket.token).map_err(|_| lost())?;
    let socket = hub.events.ok_or_else(lost)?;
    let socket = socket.with_header(TICKET_HEADER, ticket);
    let socket = socket.open_at(REMOTE_VIEW_PATH).await.ok_or_else(lost)?;
    Ok((socket, is_recorded))
}

/// Shows the screen until one side ends it. `None` when the person did.
async fn show(
    socket: Socket,
    is_recorded: bool,
    wanted: Wanted,
    commands: UnboundedReceiver<Command>,
    updates: &UnboundedSender<Update>,
) -> Option<End> {
    let (mut to_hub, from_hub) = socket.split();
    let (outgoing, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
    let viewer = Viewer {
        client: Client::new(wanted.mode, wanted.password),
        updates,
        outgoing,
        is_recorded,
        is_ready: false,
        ready_by: Instant::now() + SIGN_IN_TIME,
        is_drawn: true,
        is_whole: false,
        has_asked: true,
    };
    // Reading goes on while something large, such as the clipboard, is on its way out.
    let write = async {
        while let Some(bytes) = queue.recv().await {
            for part in bytes.chunks(MAX_MESSAGE_BYTES) {
                let sent = to_hub.send(Message::binary(part.to_vec())).await;
                if sent.is_err() {
                    return;
                }
            }
        }
    };
    let end = tokio::select! {
        end = viewer.run(from_hub, commands) => end,
        () = write => Some(lost()),
    };
    let _ = timeout(CLOSE_TIME, to_hub.close()).await;
    end
}

struct Viewer<'a> {
    client: Client,
    updates: &'a UnboundedSender<Update>,
    outgoing: UnboundedSender<Vec<u8>>,
    is_recorded: bool,
    is_ready: bool,
    ready_by: Instant,
    /// The person sees the last picture that went to them.
    is_drawn: bool,
    /// The copy of the screen holds all of an update, and not only its upper half.
    is_whole: bool,
    /// The screen server will send the next change.
    has_asked: bool,
}

impl Viewer<'_> {
    async fn run(
        mut self,
        mut from_hub: SplitStream<Socket>,
        mut commands: UnboundedReceiver<Command>,
    ) -> Option<End> {
        let mut heard = Instant::now();
        loop {
            let limit = if self.is_ready {
                heard + SILENCE
            } else {
                self.ready_by
            };
            tokio::select! {
                message = from_hub.next() => {
                    heard = Instant::now();
                    match message {
                        Some(Ok(Message::Binary(bytes))) => {
                            if let Err(end) = self.receive(&bytes) {
                                return Some(end);
                            }
                        }
                        Some(Ok(Message::Close(frame))) => {
                            let reason = frame.map(|frame| frame.reason.as_str().to_owned());
                            let reason = reason.filter(|reason| !reason.is_empty());
                            return Some(reason.map_or_else(lost, End::Failed));
                        }
                        Some(Ok(_)) => {}
                        Some(Err(_)) | None => return Some(lost()),
                    }
                }
                command = commands.recv() => self.obey(command?, &mut commands),
                () = sleep_until(limit) => {
                    return Some(if self.is_ready {
                        lost()
                    } else {
                        End::Failed("The device did not answer.".to_owned())
                    });
                }
            }
            let output = self.client.take_output();
            if !output.is_empty() {
                let _ = self.outgoing.send(output);
            }
        }
    }

    fn receive(&mut self, bytes: &[u8]) -> Result<(), End> {
        for event in self.client.receive(bytes)? {
            match event {
                Event::Greeted => self.ready_by = Instant::now() + ANSWER_TIME,
                Event::Ready { .. } => {
                    self.is_ready = true;
                    let is_recorded = self.is_recorded;
                    self.tell(Update::Ready { is_recorded });
                }
                Event::Updated => {
                    self.is_whole = true;
                    self.has_asked = false;
                }
                Event::Resized => {}
                Event::Screens(monitors) => self.tell(Update::Monitors(monitors)),
                Event::Pointer(kind) => self.tell(Update::Pointer(kind)),
                Event::Clipboard(text) => self.tell(Update::Clipboard(text)),
            }
        }
        self.show_changes();
        Ok(())
    }

    /// Does `first` and whatever else waits already.
    fn obey(&mut self, first: Command, more: &mut UnboundedReceiver<Command>) {
        let mut next = Some(first);
        while let Some(command) = next {
            next = more.try_recv().ok();
            if let Some(next) = &next
                && is_passed(&command, next)
            {
                continue;
            }
            match command {
                Command::Press(key) => self.client.press(key),
                Command::Point { buttons, x, y } => self.client.point(buttons, x, y),
                Command::Clipboard(text) => {
                    let sent = self.client.send_clipboard(&text);
                    self.tell(Update::Copied(sent));
                }
                Command::LookAt(part) => {
                    self.client.look_at(part);
                    self.has_asked = true;
                }
                Command::Drawn => {
                    self.is_drawn = true;
                    self.show_changes();
                }
            }
        }
    }

    /// Sends a picture when the last one is drawn, and asks for the next one in the meantime.
    /// So a page that nobody looks at gets no pictures, and a slow one gets no old ones.
    fn show_changes(&mut self) {
        if !self.is_ready || !self.is_drawn {
            return;
        }
        if self.is_whole && self.client.screen().has_changes() {
            let screen = self.client.screen_mut();
            let picture = Update::Picture {
                width: screen.width(),
                height: screen.height(),
                tiles: screen.take_changed(),
            };
            self.is_drawn = false;
            self.is_whole = false;
            self.tell(picture);
        }
        if !self.has_asked {
            self.client.ask_for_changes();
            self.has_asked = true;
        }
    }

    fn tell(&self, update: Update) {
        let _ = self.updates.send(update);
    }
}

/// A place that the pointer has left already. The device needs only the last one.
fn is_passed(command: &Command, next: &Command) -> bool {
    match (command, next) {
        (Command::Point { buttons, .. }, Command::Point { buttons: next, .. }) => buttons == next,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An update of a screen that is two pixels wide and one high.
    const UPDATE: [u8; 24] = [
        0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 1, 0, 0, 0, 0, 1, 2, 3, 0, 4, 5, 6, 0,
    ];
    /// Asks for the changes on that screen.
    const ASK: [u8; 10] = [3, 1, 0, 0, 0, 0, 0, 2, 0, 1];

    fn pictures(updates: &mut UnboundedReceiver<Update>) -> usize {
        let sent = std::iter::from_fn(|| updates.try_recv().ok());
        sent.filter(|update| matches!(update, Update::Picture { .. }))
            .count()
    }

    /// Risk: a page that nobody looks at keeps the device, the network and the app busy, or the
    /// picture stops for good after it was hidden.
    #[test]
    fn pictures_wait_until_the_last_one_is_drawn() {
        let (updates, mut seen) = mpsc::unbounded_channel();
        let mut viewer = Viewer {
            client: Client::new(Mode::ViewOnly, None),
            updates: &updates,
            outgoing: mpsc::unbounded_channel().0,
            is_recorded: false,
            is_ready: false,
            ready_by: Instant::now(),
            is_drawn: true,
            is_whole: false,
            has_asked: true,
        };
        let mut hello = b"RFB 003.008\n\x01\x01\0\0\0\0\0\x02\0\x01".to_vec();
        hello.extend([0; 20]);
        assert_eq!(viewer.receive(&hello), Ok(()));
        assert_eq!(viewer.receive(&UPDATE), Ok(()));
        assert_eq!(pictures(&mut seen), 1);
        assert!(viewer.client.take_output().ends_with(&ASK));

        // Not drawn yet, so nothing more is asked for.
        assert_eq!(viewer.receive(&UPDATE), Ok(()));
        assert_eq!(pictures(&mut seen), 0);
        assert!(viewer.client.take_output().is_empty());

        let (_commands, mut none) = mpsc::unbounded_channel();
        viewer.obey(Command::Drawn, &mut none);
        assert_eq!(pictures(&mut seen), 1);
        assert_eq!(viewer.client.take_output(), ASK);
    }
}
