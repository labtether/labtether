//! What a recording is shown on: a remote screen or a terminal.

use std::sync::Arc;

use labtether_client_core::recordings::Recorded;
use labtether_rfb::{Client, Event, RfbError};
use tokio::sync::mpsc;

use super::worker::Update;
use crate::tasks::time::Instant;
use crate::terminal::{GridSize, Phase, Screen, Shared};

pub(super) enum Stage {
    Picture {
        client: Box<Client>,
        /// It holds all of an update, and not only its upper half.
        is_whole: bool,
    },
    Terminal {
        /// What the window draws.
        shared: Arc<Shared>,
        /// A new terminal that is still on its way to the moment the person jumped to.
        next: Option<Box<Screen>>,
        /// A program wants to be seen only when it is done, but not later than this.
        show_at: Option<Instant>,
        has_news: bool,
    },
}

/// A terminal that nobody types in.
pub(super) fn terminal() -> Arc<Shared> {
    Arc::new(Shared::new(empty()))
}

/// The Hub writes down the real size first.
fn empty() -> Screen {
    let nobody = mpsc::channel(1).0.downgrade();
    let mut screen = Screen::new(GridSize::new(80, 24), nobody);
    screen.phase = Phase::Open;
    screen
}

impl Stage {
    pub fn new(terminal: Option<Arc<Shared>>) -> Self {
        match terminal {
            Some(shared) => Self::Terminal {
                shared,
                next: None,
                show_at: None,
                has_news: false,
            },
            None => Self::Picture {
                client: Box::new(Client::replay()),
                is_whole: false,
            },
        }
    }

    /// Everything from the start on comes again.
    pub fn start_over(&mut self) {
        match self {
            Self::Picture { client, is_whole } => {
                **client = Client::replay();
                *is_whole = false;
            }
            Self::Terminal {
                next,
                show_at,
                has_news,
                ..
            } => {
                *next = Some(Box::new(empty()));
                *show_at = None;
                *has_news = true;
            }
        }
    }

    pub fn show(&mut self, what: &Recorded) -> Result<(), RfbError> {
        match (self, what) {
            (Self::Picture { client, is_whole }, Recorded::Output(bytes)) => {
                *is_whole |= client.receive(bytes)?.contains(&Event::Updated);
                // Nobody reads the answers to a recording.
                drop(client.take_output());
            }
            (Self::Picture { .. }, Recorded::Size { .. }) => {}
            (
                Self::Terminal {
                    shared,
                    next,
                    show_at,
                    has_news,
                },
                what,
            ) => {
                *has_news = true;
                match (next, what) {
                    (Some(screen), Recorded::Output(bytes)) => *show_at = screen.feed(bytes),
                    (None, Recorded::Output(bytes)) => *show_at = shared.feed(bytes),
                    (next, &Recorded::Size { columns, rows }) => {
                        let size = GridSize::new(columns, rows);
                        match next {
                            Some(screen) => screen.resize(size),
                            None => shared.screen().resize(size),
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Shows the window a terminal as it is now. `is_over` means that nothing comes after it.
    pub fn draw_terminal(&mut self, is_over: bool) {
        let Self::Terminal {
            shared,
            next,
            show_at,
            has_news,
        } = self
        else {
            return;
        };
        if let Some(screen) = next.take() {
            *shared.screen() = *screen;
        }
        if show_at.is_some_and(|at| is_over || Instant::now() >= at) {
            *show_at = None;
            shared.screen().show_all();
            *has_news = true;
        }
        if std::mem::take(has_news) {
            shared.changed.notify_one();
        }
    }

    /// The next whole picture of a remote screen, when something in it changed.
    pub fn picture(&mut self) -> Option<Update> {
        let Self::Picture { client, is_whole } = self else {
            return None;
        };
        if !*is_whole || !client.screen().has_changes() {
            return None;
        }
        *is_whole = false;
        let screen = client.screen_mut();
        Some(Update::Picture {
            width: screen.width(),
            height: screen.height(),
            tiles: screen.take_changed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letters(shared: &Shared) -> String {
        let mut picture = Default::default();
        shared.screen().draw(false, &mut picture);
        picture.letters.iter().map(|it| it.character).collect()
    }

    /// Risk: a jump back shows text that came later, or the terminal has another size than it
    /// had, so that a program such as `top` is a mess.
    #[test]
    fn a_terminal_goes_back_to_what_it_was() {
        let shared = terminal();
        let mut stage = Stage::new(Some(Arc::clone(&shared)));
        let wide = Recorded::Size {
            columns: 120,
            rows: 3,
        };
        // The last column of a wide window. In a small one it wraps.
        let first = Recorded::Output(b"one\x1b[1;120Hx".to_vec());
        let second = Recorded::Output(b"\x1b[Htwo".to_vec());
        for what in [&wide, &first, &second] {
            stage.show(what).unwrap();
        }
        stage.draw_terminal(false);
        assert_eq!(letters(&shared), "twox");
        stage.start_over();
        for what in [&wide, &first] {
            stage.show(what).unwrap();
        }
        assert_eq!(letters(&shared), "twox", "nothing half done is shown");
        stage.draw_terminal(false);
        assert_eq!(letters(&shared), "onex");
        assert_eq!(shared.screen().size(), GridSize::new(120, 3));
    }
}
