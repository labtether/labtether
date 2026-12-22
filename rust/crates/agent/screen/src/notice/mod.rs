//! What the person at the device sees: a question before the screen opens, and for as long as it
//! is open a line that says who is watching, with a button that ends it.

mod card;
mod draw;
mod room;

use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use winit::application::ApplicationHandler;
use winit::error::EventLoopError;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::WindowId;

use card::Card;
use draw::Pen;
use room::Rooms;

/// How long a notice may be beside the screen after the screen got another size.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// It is on the screen now.
    Shown,
    Yes,
    /// Also the end of an open screen.
    No,
}

/// Opens notices from any thread.
#[derive(Clone)]
pub struct Notices {
    /// On Windows only one thread at a time may use it.
    windows: Arc<Mutex<EventLoopProxy<Request>>>,
    next: Arc<AtomicU64>,
    questions: Arc<AtomicUsize>,
}

/// A notice on the screen. It goes away with this.
pub struct Notice {
    id: u64,
    windows: EventLoopProxy<Request>,
    answers: UnboundedReceiver<Answer>,
    /// Counts the open questions.
    questions: Option<Arc<AtomicUsize>>,
}

/// What a notice says, and who hears of the answer.
#[derive(Debug)]
struct Words {
    id: u64,
    text: String,
    is_question: bool,
    answers: UnboundedSender<Answer>,
}

#[derive(Debug)]
enum Request {
    Open(Words),
    Close(u64),
    Quit,
}

impl Notices {
    pub fn ask(&self, person: &str, control: bool) -> Notice {
        let text = if control {
            format!("{person} wants to see and control this device.")
        } else {
            format!("{person} wants to see this screen.")
        };
        self.questions.fetch_add(1, Ordering::AcqRel);
        self.open(text, Some(Arc::clone(&self.questions)))
    }

    pub fn say_who(&self, person: &str, control: bool) -> Notice {
        let text = if control {
            format!("{person} controls this device")
        } else {
            format!("{person} sees this screen")
        };
        self.open(text, None)
    }

    /// Whether a question waits for the person at the device.
    pub fn is_asking(&self) -> bool {
        self.questions.load(Ordering::Acquire) > 0
    }

    pub fn quit(&self) {
        let _ = self.windows().send_event(Request::Quit);
    }

    fn windows(&self) -> EventLoopProxy<Request> {
        let windows = self.windows.lock();
        windows.unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn open(&self, text: String, questions: Option<Arc<AtomicUsize>>) -> Notice {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tell, answers) = mpsc::unbounded_channel();
        let windows = self.windows();
        // When the windows are gone, the notice has no answers, and so the screen stays closed.
        let _ = windows.send_event(Request::Open(Words {
            id,
            text,
            is_question: questions.is_some(),
            answers: tell,
        }));
        Notice {
            id,
            windows,
            answers,
            questions,
        }
    }
}

impl Notice {
    /// `None` when it cannot be shown, or not any more.
    pub async fn answer(&mut self) -> Option<Answer> {
        self.answers.recv().await
    }
}

impl Drop for Notice {
    fn drop(&mut self) {
        let _ = self.windows.send_event(Request::Close(self.id));
        if let Some(questions) = &self.questions {
            questions.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// The windows of this session, ready to be opened.
pub struct Windows(EventLoop<Request>);

/// Fails when this session has no screen.
pub fn prepare() -> Result<Windows, EventLoopError> {
    let mut windows = EventLoop::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        // No symbol in the Dock, no menu, and the person keeps typing where they were.
        windows
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_default_menu(false)
            .with_activate_ignoring_other_apps(false);
    }
    Ok(Windows(windows.build()?))
}

impl Windows {
    pub fn notices(&self) -> Notices {
        Notices {
            windows: Arc::new(Mutex::new(self.0.create_proxy())),
            next: Arc::default(),
            questions: Arc::default(),
        }
    }

    /// Shows notices until [`Notices::quit`], or until the session ends.
    pub fn run(self) -> ExitCode {
        self.0.set_control_flow(ControlFlow::Wait);
        let mut app = App {
            cards: Vec::new(),
            pen: None,
            rooms: Rooms::default(),
            looked: Instant::now(),
        };
        match self.0.run_app(&mut app) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                log::error!("the windows of this session are gone: {error}");
                ExitCode::FAILURE
            }
        }
    }
}

struct App {
    cards: Vec<Card>,
    /// Made with the first notice, because it reads the fonts of the device.
    pen: Option<Pen>,
    rooms: Rooms,
    /// When the notices were last compared with the screen.
    looked: Instant,
}

impl App {
    fn open(&mut self, windows: &ActiveEventLoop, words: Words) -> Result<(), String> {
        let pen = match &mut self.pen {
            Some(pen) => pen,
            None => self.pen.insert(Pen::new()?),
        };
        // Below the ones that are there.
        let row = self.cards.iter().filter(|card| !card.is_question).count();
        let room = self.rooms.main(windows);
        let card = Card::open(windows, room, pen, words, row)?;
        self.cards.push(card);
        Ok(())
    }
}

impl ApplicationHandler<Request> for App {
    fn resumed(&mut self, _: &ActiveEventLoop) {}

    fn user_event(&mut self, windows: &ActiveEventLoop, request: Request) {
        match request {
            Request::Open(words) => {
                // Without a card its sender is gone, which the session notices.
                if let Err(error) = self.open(windows, words) {
                    log::error!("cannot show a notice: {error}");
                }
            }
            Request::Close(id) => self.cards.retain(|card| card.id != id),
            Request::Quit => windows.exit(),
        }
    }

    fn about_to_wait(&mut self, windows: &ActiveEventLoop) {
        if self.cards.is_empty() {
            windows.set_control_flow(ControlFlow::Wait);
            return;
        }
        if self.looked.elapsed() >= LOOK_AGAIN {
            self.looked = Instant::now();
            if let Some(room) = self.rooms.main(windows) {
                for card in &mut self.cards {
                    card.stay_on_screen(room);
                }
            }
        }
        windows.set_control_flow(ControlFlow::WaitUntil(self.looked + LOOK_AGAIN));
    }

    fn window_event(&mut self, _: &ActiveEventLoop, window: WindowId, event: WindowEvent) {
        let place = self.cards.iter().position(|card| card.is(window));
        let (Some(place), Some(pen)) = (place, &mut self.pen) else {
            return;
        };
        if let Err(error) = self.cards[place].take(&event, pen) {
            log::error!("cannot draw a notice: {error}");
            self.cards.remove(place);
        }
    }
}
