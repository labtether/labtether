//! Writes one recording while its session goes on. The session never waits for it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use labtether_client_core::recordings::{Recorded, RecordingEvent};
use labtether_hub_db::StoreError;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, timeout_at};

use super::{Recordings, place};
use crate::data_key::DataKey;

/// A part is saved when it is this large or this old.
const PART_BYTES: usize = 64 * 1024;
const PART_AGE: Duration = Duration::from_secs(2);
/// The longest recording. The session goes on without it.
const MAX_BYTES: usize = 128 * 1024 * 1024;
/// What may wait in memory for a slow database.
const MAX_WAITING: usize = 8 * 1024 * 1024;

/// Why a recording is over. The Hub also writes `hub_stopped` at its next start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Finished,
    SizeLimit,
    SpaceLimit,
    TooFast,
    /// The app of the person used a picture that cannot be shown again.
    UnknownPicture,
    Failed,
}

enum Fed {
    Event(RecordingEvent),
    /// Nothing comes after this.
    Stop(End),
}

impl End {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::SizeLimit => "size_limit",
            Self::SpaceLimit => "space_limit",
            Self::TooFast => "too_fast",
            Self::UnknownPicture => "unknown_picture",
            Self::Failed => "failed",
        }
    }
}

/// Takes what goes to the screen of the person. Dropping it ends the recording.
pub struct Recorder {
    began: Instant,
    /// `None` after the recording ended before the session.
    feed: Option<UnboundedSender<Fed>>,
    /// Bytes that are not in the database yet.
    waiting: Arc<AtomicUsize>,
}

impl Recorder {
    pub(super) fn start(recordings: Recordings, id: String) -> Self {
        let (feed, fed) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let writer = Writer {
            recordings,
            id,
            part: Vec::new(),
            parts: 0,
            saved: 0,
            last_ms: 0,
            waiting: Arc::clone(&waiting),
        };
        tokio::spawn(writer.run(fed));
        Self {
            began: Instant::now(),
            feed: Some(feed),
            waiting,
        }
    }

    /// Bytes that the person gets to see, exactly as they are sent to their app.
    pub fn output(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let waiting = self.waiting.fetch_add(bytes.len(), Ordering::Relaxed);
        if waiting + bytes.len() > MAX_WAITING {
            // A gap would play back as something that never was on the screen.
            self.stop(End::TooFast);
            return;
        }
        self.add(Recorded::Output(bytes.to_vec()));
    }

    /// The window of a terminal, at the start and at each change.
    pub fn size(&mut self, columns: u16, rows: u16) {
        self.add(Recorded::Size { columns, rows });
    }

    pub(crate) fn stop_at_unknown_picture(&mut self) {
        self.stop(End::UnknownPicture);
    }

    fn add(&mut self, what: Recorded) {
        let at_ms = u32::try_from(self.began.elapsed().as_millis()).unwrap_or(u32::MAX);
        let event = Fed::Event(RecordingEvent { at_ms, what });
        // The writer is gone after it came to a limit.
        if self
            .feed
            .as_ref()
            .is_some_and(|feed| feed.send(event).is_err())
        {
            self.feed = None;
        }
    }

    fn stop(&mut self, end: End) {
        if let Some(feed) = self.feed.take() {
            let _ = feed.send(Fed::Stop(end));
        }
    }
}

struct Writer {
    recordings: Recordings,
    id: String,
    /// Events that are not saved yet.
    part: Vec<u8>,
    parts: i32,
    saved: usize,
    last_ms: u32,
    waiting: Arc<AtomicUsize>,
}

impl Writer {
    async fn run(mut self, mut fed: UnboundedReceiver<Fed>) {
        let end = self.write(&mut fed).await;
        // From here on the recorder has nowhere to send to.
        drop(fed);
        let Some(pg) = &self.recordings.inner.pg else {
            return;
        };
        let ended = pg.end(&self.id, end.as_str(), i64::from(self.last_ms));
        if let Err(err) = ended.await {
            // The next start of the Hub closes it.
            eprintln!("labtether-hub: a recording was not closed: {err}");
        }
    }

    async fn write(&mut self, fed: &mut UnboundedReceiver<Fed>) -> End {
        let mut save_at = None;
        loop {
            let next = match save_at {
                Some(at) => timeout_at(at, fed.recv()).await,
                None => Ok(fed.recv().await),
            };
            let end = match next {
                Ok(Some(Fed::Event(event))) => {
                    self.take(&event);
                    if self.part.len() < PART_BYTES {
                        save_at.get_or_insert_with(|| Instant::now() + PART_AGE);
                        continue;
                    }
                    None
                }
                Ok(Some(Fed::Stop(end))) => Some(end),
                Ok(None) => Some(End::Finished),
                // What waits is old enough.
                Err(_) => None,
            };
            save_at = None;
            match (self.save().await, end) {
                (Err(end), _) | (Ok(()), Some(end)) => return end,
                (Ok(()), None) => {}
            }
        }
    }

    fn take(&mut self, event: &RecordingEvent) {
        self.last_ms = event.at_ms;
        event.write(&mut self.part);
        if let Recorded::Output(bytes) = &event.what {
            self.waiting.fetch_sub(bytes.len(), Ordering::Relaxed);
        }
    }

    async fn save(&mut self) -> Result<(), End> {
        if self.part.is_empty() {
            return Ok(());
        }
        if self.saved + self.part.len() > MAX_BYTES {
            return Err(End::SizeLimit);
        }
        let part = std::mem::take(&mut self.part);
        let sealed = self.seal(&part).ok_or(End::Failed)?;
        let recordings = &self.recordings;
        let room = recordings.make_room(sealed.len()).await;
        if !room.map_err(|err| lost(&err))? {
            return Err(End::SpaceLimit);
        }
        let pg = recordings.inner.pg.as_ref().ok_or(End::Failed)?;
        let duration = i64::from(self.last_ms);
        let added = pg.add_part(&self.id, self.parts, &sealed, duration).await;
        added.map_err(|err| lost(&err))?;
        self.parts += 1;
        self.saved += part.len();
        Ok(())
    }

    fn seal(&self, part: &[u8]) -> Option<Vec<u8>> {
        let DataKey::Ready(key) = self.recordings.inner.key.get() else {
            return None;
        };
        let place = place(&self.id, self.parts)?;
        key.seal(place.as_bytes(), part).ok()
    }
}

fn lost(err: &StoreError) -> End {
    eprintln!("labtether-hub: a recording stopped: {err}");
    End::Failed
}
