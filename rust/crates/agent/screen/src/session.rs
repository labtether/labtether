//! One open screen, from the question at the device to the last picture.

mod paint;

use std::sync::mpsc as threads;
use std::thread;
use std::time::Duration;

use labtether_agent_platform::screen::{DATA, END, MAX_PART_BYTES, Order, part_head};
use labtether_rfb::{GREETING, Host, KeyPress, Mode, Takes, Wish, copied_text};
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{broadcast, mpsc};
use tokio::time::{sleep, timeout};

use crate::door::Stream;
use crate::helper::Shared;
use crate::lock::Lock;
use crate::notice::{Answer, Notice, Notices};
use crate::source::{self, Hands, Screen, Source, Stop};
use paint::Look;

/// The app waits a little longer than this.
const ANSWER_TIME: Duration = Duration::from_secs(45);
const SHOW_TIME: Duration = Duration::from_secs(5);
const LOCK_CHECK: Duration = Duration::from_secs(2);
const LAST_WORDS_TIME: Duration = Duration::from_secs(5);
const CHUNK_BYTES: usize = 16 * 1024;
/// An app says its version, chooses a sign-in and no more before the screen is open.
const MAX_EARLY_BYTES: usize = 1024;
/// Pictures that wait for a slow connection. The app asks for the next one when it has the last.
const WAITING_PICTURES: usize = 2;
const NAME: &str = "LabTether";

const REFUSED: &str = "The person at the device refused.";
const NO_ANSWER: &str = "Nobody at the device allowed it in time.";
const ENDED: &str = "The person at the device ended it.";
const LOCKED: &str = "The screen of this device is locked.";
const NO_NOTICE: &str = "This device cannot show who is watching, so its screen stays closed.";
const NOT_VNC: &str = "The app sent something that is not VNC.";

/// `None` when the viewer left.
type End = Option<String>;

fn end(words: &str) -> End {
    Some(words.to_owned())
}

pub async fn run(stream: Stream, order: Order, shared: Shared) {
    let (from, to) = tokio::io::split(stream);
    let mut viewer = Viewer {
        from,
        early: Vec::new(),
    };
    let mut out = Out {
        to,
        bytes: Vec::new(),
        sent: 0,
    };
    let kind = if order.control { "control" } else { "view" };
    log::info!("{} asked to {kind} this screen", order.person);
    let reason = show(&mut viewer, &mut out, &order, &shared).await;
    if let Some(words) = &reason {
        let last_words = async {
            // The rest of a part, or the agent would take these words for a picture.
            out.flush().await?;
            out.put(END, words.as_bytes());
            out.flush().await
        };
        let _ = timeout(LAST_WORDS_TIME, last_words).await;
    }
    let words = reason.as_deref().unwrap_or("disconnected");
    log::info!("the screen is closed for {}: {words}", order.person);
}

async fn show(viewer: &mut Viewer, out: &mut Out, order: &Order, shared: &Shared) -> End {
    // The app waits longer when it knows that the device is there.
    out.put(DATA, GREETING);
    if out.flush().await.is_err() {
        return None;
    }
    if order.ask && !source::asks_by_itself() {
        let question = shared.notices.ask(&order.person, order.control);
        match viewer.meanwhile(consent(question)).await {
            Some(Ok(())) => {}
            Some(Err(words)) => return end(words),
            None => return None,
        }
    }
    let source = match viewer.meanwhile(source::open(order.control)).await {
        Some(Ok(source)) => source,
        Some(Err(stop)) => return Some(stop.0),
        None => return None,
    };
    let mut notice = shared.notices.say_who(&order.person, order.control);
    let shown = timeout(SHOW_TIME, notice.answer());
    if !matches!(viewer.meanwhile(shown).await?, Ok(Some(Answer::Shown))) {
        return end(NO_NOTICE);
    }
    tokio::select! {
        reason = pass(viewer, out, source, order, shared) => reason,
        () = until_locked() => end(LOCKED),
        // The button, or the window is gone.
        _ = notice.answer() => end(ENDED),
    }
}

async fn consent(mut question: Notice) -> Result<(), &'static str> {
    let answer = async {
        loop {
            match question.answer().await {
                Some(Answer::Shown) => {}
                Some(Answer::Yes) => return Ok(()),
                Some(Answer::No) => return Err(REFUSED),
                None => return Err(NO_NOTICE),
            }
        }
    };
    timeout(ANSWER_TIME, answer).await.unwrap_or(Err(NO_ANSWER))
}

async fn until_locked() {
    let lock = Lock::new().await;
    while !lock.is_locked().await {
        sleep(LOCK_CHECK).await;
    }
}

/// What the viewer sends.
struct Viewer {
    from: ReadHalf<Stream>,
    /// What came before the screen was open.
    early: Vec<u8>,
}

impl Viewer {
    /// Waits for `work` and keeps what the viewer sends. `None` when the viewer left.
    async fn meanwhile<T>(&mut self, work: impl Future<Output = T>) -> Option<T> {
        tokio::pin!(work);
        let mut chunk = [0_u8; 256];
        loop {
            tokio::select! {
                done = &mut work => return Some(done),
                read = self.from.read(&mut chunk) => match read {
                    Ok(count @ 1..) if self.early.len() < MAX_EARLY_BYTES => {
                        self.early.extend_from_slice(&chunk[..count]);
                    }
                    _ => return None,
                },
            }
        }
    }
}

/// Parts on their way to the agent. A part that was begun can go on later.
struct Out {
    to: WriteHalf<Stream>,
    bytes: Vec<u8>,
    sent: usize,
}

impl Out {
    fn put(&mut self, kind: u8, bytes: &[u8]) {
        for part in bytes.chunks(MAX_PART_BYTES) {
            self.bytes.extend_from_slice(&part_head(kind, part.len()));
            self.bytes.extend_from_slice(part);
        }
    }

    async fn flush(&mut self) -> std::io::Result<()> {
        while self.sent < self.bytes.len() {
            let count = self.to.write(&self.bytes[self.sent..]).await?;
            if count == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            self.sent += count;
        }
        self.bytes.clear();
        self.sent = 0;
        self.to.flush().await
    }
}

/// Passes on pictures, keys, clicks and copied text. The screen, the mouse and keyboard, and the
/// connection each have a thread or task of their own, so none of them waits for another.
async fn pass(
    viewer: &mut Viewer,
    out: &mut Out,
    source: Source,
    order: &Order,
    shared: &Shared,
) -> End {
    let size = source.screen.size();
    let mode = if order.control {
        Mode::Control
    } else {
        Mode::ViewOnly
    };
    let (looks, wanted) = threads::channel();
    let (pictures, mut painted) = mpsc::channel(WAITING_PICTURES);
    let (answers, mut answered) = mpsc::unbounded_channel();
    if !start_painter(source.screen, wanted, pictures.clone()) {
        return Some(Stop::lost("there is no thread for the pictures").0);
    }
    let mut input = Input {
        host: Host::new(mode, size, NAME),
        looks,
        moves: source
            .hands
            .and_then(|hands| start_hands(hands, shared.notices.clone())),
        answers,
        shared,
        takes: None,
    };
    let write = async {
        loop {
            let bytes = tokio::select! {
                biased;
                Some(bytes) = answered.recv() => bytes,
                painted = painted.recv() => match painted {
                    Some(Ok(bytes)) => bytes,
                    Some(Err(reason)) => return Some(reason),
                    None => return None,
                },
            };
            out.put(DATA, &bytes);
            if out.flush().await.is_err() {
                return None;
            }
        }
    };
    let copied = order.control.then(|| shared.board.watch());
    tokio::select! {
        reason = input.follow(viewer, copied, &pictures) => reason,
        reason = write => reason,
    }
}

/// The next text that somebody copied on the device. It never comes without the right to control.
async fn next_text(copied: &mut Option<broadcast::Receiver<String>>) -> String {
    while let Some(texts) = copied {
        match texts.recv().await {
            Ok(text) => return text,
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => *copied = None,
        }
    }
    std::future::pending().await
}

type Painted = Result<Vec<u8>, String>;

fn start_painter(
    screen: Box<dyn Screen>,
    looks: threads::Receiver<Look>,
    out: mpsc::Sender<Painted>,
) -> bool {
    let thread = thread::Builder::new().name("labtether-paint".to_owned());
    let paint = move || {
        if let Err(stop) = paint::run(screen, &looks, |bytes| out.blocking_send(Ok(bytes)).is_ok())
        {
            let _ = out.blocking_send(Err(stop.0));
        }
    };
    thread.spawn(paint).is_ok()
}

enum Move {
    Press(KeyPress),
    Point { buttons: u8, x: u32, y: u32 },
}

fn start_hands(mut hands: Box<dyn Hands>, notices: Notices) -> Option<threads::Sender<Move>> {
    let (moves, next) = threads::channel();
    let work = move || {
        while let Ok(next) = next.recv() {
            // Only the person at the device answers a question there.
            if notices.is_asking() {
                continue;
            }
            match next {
                Move::Press(key) => hands.press(key),
                Move::Point { buttons, x, y } => hands.point(buttons, x, y),
            }
        }
    };
    let thread = thread::Builder::new().name("labtether-hands".to_owned());
    thread.spawn(work).ok().map(|_| moves)
}

struct Input<'a> {
    host: Host,
    looks: threads::Sender<Look>,
    moves: Option<threads::Sender<Move>>,
    answers: mpsc::UnboundedSender<Vec<u8>>,
    shared: &'a Shared,
    /// Known when the viewer has asked for a picture.
    takes: Option<Takes>,
}

impl Input<'_> {
    /// Does what the viewer sends, and gives them what is copied on the device.
    async fn follow(
        &mut self,
        viewer: &mut Viewer,
        mut copied: Option<broadcast::Receiver<String>>,
        pictures: &mpsc::Sender<Painted>,
    ) -> End {
        let early = std::mem::take(&mut viewer.early);
        if let Err(end) = self.receive(&early) {
            return end;
        }
        let mut chunk = vec![0_u8; CHUNK_BYTES];
        loop {
            tokio::select! {
                read = viewer.from.read(&mut chunk) => {
                    let Ok(count @ 1..) = read else {
                        return None;
                    };
                    if let Err(end) = self.receive(&chunk[..count]) {
                        return end;
                    }
                }
                text = next_text(&mut copied) => {
                    let text = self.takes.and_then(|takes| copied_text(&text, takes));
                    // Behind the pictures: the first one says what the text is written in.
                    if let Some(bytes) = text {
                        let _ = pictures.send(Ok(bytes)).await;
                    }
                }
            }
        }
    }

    fn receive(&mut self, bytes: &[u8]) -> Result<(), End> {
        let wishes = self.host.receive(bytes).map_err(|_| end(NOT_VNC))?;
        let answer = self.host.take_output();
        if !answer.is_empty() {
            let _ = self.answers.send(answer);
        }
        for wish in wishes {
            match wish {
                Wish::Picture {
                    area,
                    only_changes,
                    takes,
                } => {
                    self.takes = Some(takes);
                    let _ = self.looks.send(Look {
                        area,
                        only_changes,
                        takes,
                    });
                }
                Wish::Press(key) => self.do_move(Move::Press(key)),
                Wish::Point { buttons, x, y } => self.do_move(Move::Point { buttons, x, y }),
                Wish::Clipboard(text) => self.shared.board.set(text),
            }
        }
        Ok(())
    }

    fn do_move(&self, next: Move) {
        if let Some(moves) = &self.moves {
            let _ = moves.send(next);
        }
    }
}
