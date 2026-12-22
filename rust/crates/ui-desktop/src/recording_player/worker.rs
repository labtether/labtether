//! Reads a recording from the Hub and plays it, on a thread of its own, so that neither the
//! window nor the lists of the Hub wait for it. It stays in memory and never on the disk.

use std::thread;
use std::time::Duration;

use labtether_client_core::recordings::{Recorded, RecordingEvent, RecordingPart};
use labtether_rfb::{Client, Event, Tile};
use tokio::runtime::Builder;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::{self, Receiver, Sender, UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, sleep, timeout};

use super::playback::Playback;
use crate::LiveHubConfig;
use crate::live::Hub;

/// For one answer of the Hub, which is about 1 MB.
const READ_TIME: Duration = Duration::from_secs(60);
/// How much is put on the screen before the person is heard again.
const SLICE: usize = 1024 * 1024;
/// How often the window hears of the time while it plays.
const TICK: Duration = Duration::from_millis(200);
const PARTS_WAITING: usize = 2;
const UNREADABLE: &str = "This recording is damaged from here on.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    Play(bool),
    Speed(u32),
    Jump(Duration),
    /// The last picture is on the screen of the person, so there may be a next one.
    Drawn,
}

/// How far it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Progress {
    pub position: Duration,
    /// How long all of it is, once all of it came.
    pub end: Option<Duration>,
    pub is_playing: bool,
    pub is_waiting: bool,
}

pub(super) enum Update {
    Progress(Progress),
    /// The parts of the screen that changed, and its size.
    Picture {
        tiles: Vec<Tile>,
        width: u32,
        height: u32,
    },
    /// Why it does not go on. Nothing comes after this.
    Failed(String),
}

/// Dropping it ends the thread.
pub(super) struct Worker {
    commands: UnboundedSender<Command>,
}

impl Worker {
    pub fn start(hub: LiveHubConfig, id: String) -> (Self, UnboundedReceiver<Update>) {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (updates, update_rx) = mpsc::unbounded_channel();
        // Without a thread the channel closes, and the player says that it does not go on.
        let _ = thread::Builder::new()
            .name("labtether-player".to_owned())
            .spawn(move || run(&hub, &id, command_rx, &updates));
        (Self { commands }, update_rx)
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

fn run(
    hub: &LiveHubConfig,
    id: &str,
    commands: UnboundedReceiver<Command>,
    updates: &UnboundedSender<Update>,
) {
    let Ok(runtime) = Builder::new_current_thread().enable_all().build() else {
        return;
    };
    runtime.block_on(async {
        let (parts, arrived) = mpsc::channel(PARTS_WAITING);
        let player = Player {
            playback: Playback::new(),
            screen: Client::replay(),
            updates,
            is_drawn: true,
            is_whole: false,
            told: None,
        };
        // Reading and playing go on side by side. Only a problem ends the reading early.
        let problem = tokio::select! {
            problem = player.run(arrived, commands) => problem,
            Err(problem) = read(hub, id, parts) => Some(problem),
            () = updates.closed() => None,
        };
        if let Some(problem) = problem {
            let _ = updates.send(Update::Failed(problem));
        }
    });
}

async fn read(
    config: &LiveHubConfig,
    id: &str,
    parts: Sender<RecordingPart>,
) -> Result<(), String> {
    let address = &config.hub_url;
    let (hub, _) = Hub::open(config)
        .await
        .map_err(|failure| failure.message(address))?;
    let mut next = Some(0);
    while let Some(from) = next {
        let part = match timeout(READ_TIME, hub.client.read_recording(id, from)).await {
            Ok(Ok(part)) => part,
            Ok(Err(error)) => return Err(hub.explain(&error).await.message(address)),
            Err(_) => return Err(labtether_ui_state::HubFailure::NoAnswer.message(address)),
        };
        next = part.next;
        if parts.send(part).await.is_err() {
            break;
        }
    }
    Ok(())
}

struct Player<'a> {
    playback: Playback,
    screen: Client,
    updates: &'a UnboundedSender<Update>,
    /// The person sees the last picture that went to them.
    is_drawn: bool,
    /// The screen holds all of an update, and not only its upper half.
    is_whole: bool,
    /// What the window knows.
    told: Option<Progress>,
}

impl Player<'_> {
    /// Returns why it does not go on, or `None` when the person closed it.
    async fn run(
        mut self,
        mut arrived: Receiver<RecordingPart>,
        mut commands: UnboundedReceiver<Command>,
    ) -> Option<String> {
        let mut before = Instant::now();
        loop {
            // Whatever waits already, so that a slider that is dragged leads to one jump.
            loop {
                match commands.try_recv() {
                    Ok(command) => self.obey(command),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return None,
                }
            }
            let now = Instant::now();
            self.playback.advance(now - before);
            before = now;
            if self.show_due().is_err() {
                return Some(UNREADABLE.to_owned());
            }
            let is_behind = self.playback.is_behind();
            if !is_behind {
                self.show_picture();
                self.tell();
            }
            let pause = match self.playback.wait() {
                Some(wait) => wait.min(TICK),
                None => TICK,
            };
            tokio::select! {
                command = commands.recv() => self.obey(command?),
                part = arrived.recv(), if !self.playback.is_complete => match part {
                    Some(part) => self.playback.add(part.events),
                    None => self.playback.is_complete = true,
                },
                // A recording that stands still has nothing to do.
                () = sleep(pause), if is_behind || self.playback.is_playing => {}
            }
        }
    }

    fn obey(&mut self, command: Command) {
        let starts_over = match command {
            Command::Play(on) => self.playback.play(on),
            Command::Speed(speed) => {
                self.playback.speed = speed.max(1);
                false
            }
            Command::Jump(to) => self.playback.jump(to),
            Command::Drawn => {
                self.is_drawn = true;
                false
            }
        };
        if starts_over {
            self.screen = Client::replay();
            self.is_whole = false;
        }
    }

    fn show_due(&mut self) -> Result<(), labtether_rfb::RfbError> {
        for RecordingEvent { what, .. } in self.playback.take_due(SLICE) {
            let Recorded::Output(bytes) = what else {
                continue;
            };
            let events = self.screen.receive(bytes)?;
            self.is_whole |= events.contains(&Event::Updated);
        }
        // Nobody reads the answers to a recording.
        drop(self.screen.take_output());
        Ok(())
    }

    /// One picture at a time, and the next one when the last one is drawn.
    fn show_picture(&mut self) {
        if !self.is_drawn || !self.is_whole || !self.screen.screen().has_changes() {
            return;
        }
        let screen = self.screen.screen_mut();
        let picture = Update::Picture {
            width: screen.width(),
            height: screen.height(),
            tiles: screen.take_changed(),
        };
        self.is_drawn = false;
        self.is_whole = false;
        let _ = self.updates.send(picture);
    }

    fn tell(&mut self) {
        let playback = &self.playback;
        let now = Progress {
            position: playback.position(),
            end: playback.is_complete.then(|| playback.end()),
            is_playing: playback.is_playing,
            is_waiting: playback.is_waiting(),
        };
        let is_old_news = self.told.is_some_and(|told| {
            let moved = now.position.abs_diff(told.position);
            let same = Progress {
                position: now.position,
                ..told
            };
            same == now && (moved.is_zero() || (now.is_playing && moved < TICK))
        });
        if !is_old_news {
            self.told = Some(now);
            let _ = self.updates.send(Update::Progress(now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen that is two pixels wide and one high, with a name of no letters.
    fn description() -> Vec<u8> {
        let mut bytes = vec![0, 2, 0, 1];
        bytes.extend([0; 20]);
        bytes
    }

    fn update(color: u8) -> Vec<u8> {
        let mut bytes = vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 1, 0, 0, 0, 0];
        bytes.extend([color; 8]);
        bytes
    }

    fn event(at_ms: u32, bytes: Vec<u8>) -> RecordingEvent {
        RecordingEvent {
            at_ms,
            what: Recorded::Output(bytes),
        }
    }

    async fn color(updates: &mut UnboundedReceiver<Update>) -> u8 {
        loop {
            match updates.recv().await {
                Some(Update::Picture { tiles, .. }) => return tiles[0].pixels[0],
                Some(Update::Progress(_)) => {}
                Some(Update::Failed(why)) => panic!("{why}"),
                None => panic!("the player stopped"),
            }
        }
    }

    /// Risk: after a jump back the person sees a mixture of two moments, or the player goes on
    /// working for nobody after it was closed.
    #[tokio::test]
    async fn a_jump_back_shows_the_screen_of_that_moment() {
        let (updates, mut seen) = mpsc::unbounded_channel();
        let (commands, orders) = mpsc::unbounded_channel();
        let (parts, arrived) = mpsc::channel(1);
        let player = Player {
            playback: Playback::new(),
            screen: Client::replay(),
            updates: &updates,
            is_drawn: true,
            is_whole: false,
            told: None,
        };
        let person = async {
            let events = vec![
                event(0, description()),
                event(10, update(1)),
                event(5_000, update(2)),
                event(9_000, update(3)),
            ];
            parts
                .send(RecordingPart { events, next: None })
                .await
                .unwrap();
            drop(parts);
            assert_eq!(color(&mut seen).await, 1);
            for (to, expected) in [(5, 2), (1, 1)] {
                let to = Duration::from_secs(to);
                for command in [Command::Play(false), Command::Jump(to), Command::Drawn] {
                    commands.send(command).unwrap();
                }
                assert_eq!(color(&mut seen).await, expected);
            }
            drop(commands);
        };
        let (problem, ()) = tokio::join!(player.run(arrived, orders), person);
        assert_eq!(problem, None);
    }
}
