//! Plays a recording of a session, in place of the list on the Audit Log page.
//!
//! - `playback` knows which moment it is and what was on the screen then.
//! - `worker` reads the recording from the Hub and plays it beside the window.
//! - `stage` is the remote screen or the terminal that it plays on.
//! - `view` draws it, and the controls below it.

mod playback;
mod stage;
mod view;
mod worker;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Weak;
use std::time::Duration;

use gpui::{AppContext, Bounds, Context, Entity, FocusHandle, Pixels, Task, Window};
use labtether_client_core::recordings::RecordingRecord;
use labtether_ui_state::Page;

use crate::remote_view::picture::Picture;
use crate::terminal::TerminalView;
use crate::views::recording_words::title;
use crate::{DesktopShell, LiveHubConfig};
use stage::Stage;
use worker::{Command, Progress, Update, Worker};

/// How far one press of an arrow key goes.
const STEP: Duration = Duration::from_secs(10);
const LOST: &str = "The recording stopped.";

pub(crate) struct RecordingPlayer {
    recording: RecordingRecord,
    /// `None` after a problem.
    worker: Option<Worker>,
    progress: Progress,
    speed: u32,
    /// Where the person holds the slider, until they let go.
    held: Option<Duration>,
    problem: Option<String>,
    picture: Picture,
    /// Instead of `picture`, when this is the recording of a terminal.
    terminal: Option<Entity<TerminalView>>,
    /// A picture came that was not drawn yet.
    is_fresh: bool,
    /// Where the slider is in the window.
    track: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
    _updates: Task<()>,
}

impl RecordingPlayer {
    fn new(
        recording: RecordingRecord,
        hub: LiveHubConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shared = (recording.kind == "terminal").then(stage::terminal);
        let terminal = shared.clone().map(|shared| {
            let label = title(&recording);
            cx.new(|cx| {
                TerminalView::new("player-terminal".to_owned(), label, Weak::new(), shared, cx)
            })
        });
        let id = recording.id.clone();
        let (worker, mut updates) = Worker::start(hub, id, Stage::new(shared));
        let task = cx.spawn_in(window, async move |player, cx| {
            while let Some(update) = updates.recv().await {
                let handled = player.update_in(cx, |player, window, cx| {
                    player.take_update(update, window, cx);
                });
                if handled.is_err() {
                    return;
                }
            }
            // Its work ended, with or without a reason.
            let _ = player.update(cx, |player, cx| {
                player.fail(LOST.to_owned());
                cx.notify();
            });
        });
        let focus = cx.focus_handle().tab_index(0).tab_stop(true);
        window.focus(&focus, cx);
        Self {
            recording,
            worker: Some(worker),
            progress: Progress::default(),
            speed: 1,
            held: None,
            problem: None,
            picture: Picture::default(),
            terminal,
            is_fresh: false,
            track: Rc::default(),
            focus,
            _updates: task,
        }
    }

    pub(crate) const fn recording(&self) -> &RecordingRecord {
        &self.recording
    }

    fn take_update(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        match update {
            Update::Progress(progress) => self.progress = progress,
            Update::Picture {
                tiles,
                width,
                height,
            } => {
                self.picture.update(tiles, width, height).forget(window, cx);
                self.is_fresh = true;
            }
            Update::Failed(problem) => self.fail(problem),
        }
        cx.notify();
    }

    fn fail(&mut self, problem: String) {
        self.worker = None;
        self.progress.is_playing = false;
        self.progress.is_waiting = false;
        self.problem.get_or_insert(problem);
    }

    fn send(&self, command: Command) {
        if let Some(worker) = &self.worker {
            worker.send(command);
        }
    }

    /// How long the recording is. The Hub said so before all of it came.
    fn duration(&self) -> Duration {
        let end = self.progress.end;
        end.unwrap_or(Duration::from_millis(self.recording.duration_ms))
    }

    /// The moment on the slider.
    fn moment(&self) -> Duration {
        self.held.unwrap_or(self.progress.position)
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.progress.is_playing = !self.progress.is_playing;
        self.send(Command::Play(self.progress.is_playing));
        cx.notify();
    }

    fn set_speed(&mut self, speed: u32, cx: &mut Context<Self>) {
        self.speed = speed;
        self.send(Command::Speed(speed));
        cx.notify();
    }

    fn jump(&mut self, to: Duration, cx: &mut Context<Self>) {
        let to = to.min(self.duration());
        self.progress.position = to;
        self.send(Command::Jump(to));
        cx.notify();
    }
}

impl DesktopShell {
    /// Changes between the events and the recordings of the Audit Log page.
    pub(crate) fn show_recordings(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        self.state.admin.recordings_on_screen = on_screen;
        cx.notify();
    }

    pub(crate) fn play_recording(
        &mut self,
        recording: RecordingRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hub) = self.session_config.clone() else {
            return;
        };
        self.close_player(window, cx);
        let player = cx.new(|cx| RecordingPlayer::new(recording, hub, window, cx));
        self.player = Some(player);
        cx.notify();
    }

    pub(crate) fn close_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(player) = self.player.take() else {
            return;
        };
        let has_keyboard = player.read(cx).focus.contains_focused(window, cx);
        player.update(cx, |player, cx| {
            player.picture.clear().forget(window, cx);
        });
        if has_keyboard {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// A recording plays only while somebody looks at it.
    pub(crate) fn close_unseen_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_seen = self.state.active_page == Page::AuditLog
            && self.state.admin.recordings_on_screen
            && self.state.can("recordings:read");
        if self.player.is_some() && !is_seen {
            self.close_player(window, cx);
        }
    }

    pub(crate) const fn player(&self) -> Option<&Entity<RecordingPlayer>> {
        self.player.as_ref()
    }
}
