//! Reads the pictures of the monitors, one GStreamer for each. It sends a picture when something
//! changed on the monitor, and keeps only the newest while nobody reads.

use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::process::{Child, ChildStdout};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use labtether_agent_security::screen_stream;
use labtether_rfb::{Canvas, Overlay, PointerKind, Rect};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use tokio::sync::mpsc::UnboundedSender;

use super::{Act, Monitor};
use crate::source::{Screen, Stop};

const PIXEL_BYTES: usize = 4;

struct Feed {
    program: Child,
    pictures: ChildStdout,
    place: Rect,
    /// A picture is there, or will be soon.
    is_ready: bool,
}

pub struct Capture {
    feeds: Vec<Feed>,
    monitors: Vec<Rect>,
    size: (u32, u32),
    picture: Vec<u8>,
    /// The person ended it with the means of the desktop.
    is_closed: Arc<AtomicBool>,
    /// The session of the portal lives as long as this.
    _open: UnboundedSender<Act>,
}

impl Capture {
    pub fn start(
        pictures: OwnedFd,
        monitors: Vec<Monitor>,
        is_closed: Arc<AtomicBool>,
        open: UnboundedSender<Act>,
    ) -> std::io::Result<Self> {
        if monitors.is_empty() {
            return Err(std::io::Error::other("no monitor was chosen"));
        }
        let mut feeds = Vec::new();
        for Monitor { node, place } in &monitors {
            let size = (place.width, place.height);
            let mut program = screen_stream::start(pictures.try_clone()?, *node, size)?;
            let pictures = program.stdout.take();
            feeds.push(Feed {
                pictures: pictures.ok_or_else(|| std::io::Error::other("no pictures"))?,
                program,
                place: *place,
                is_ready: true,
            });
        }
        let places = || monitors.iter().map(|monitor| monitor.place);
        let size = (
            places().map(Rect::right).max().unwrap_or(0),
            places().map(Rect::bottom).max().unwrap_or(0),
        );
        Ok(Self {
            feeds,
            monitors: places().collect(),
            size,
            picture: Vec::new(),
            is_closed,
            _open: open,
        })
    }

    fn check(&self) -> Result<(), Stop> {
        if self.is_closed.load(Ordering::Acquire) {
            return Err(Stop("The person at the device ended it.".to_owned()));
        }
        Ok(())
    }
}

impl Screen for Capture {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn monitors(&self) -> &[Rect] {
        &self.monitors
    }

    fn wait(&mut self, canvas: &mut Canvas, area: Rect, most: Duration) -> Result<(), Stop> {
        self.check()?;
        let is_seen = |feed: &&mut Feed| !feed.place.overlap(area).is_empty();
        let mut feeds: Vec<&mut Feed> = self.feeds.iter_mut().filter(is_seen).collect();
        let mut waiting: Vec<PollFd<'_>> = feeds
            .iter()
            .map(|feed| PollFd::from_borrowed_fd(feed.pictures.as_fd(), PollFlags::IN))
            .collect();
        let most = Timespec {
            tv_sec: most.as_secs() as _,
            tv_nsec: most.subsec_nanos().into(),
        };
        if poll(&mut waiting, Some(&most)).is_err() {
            return Ok(());
        }
        let ready: Vec<bool> = waiting.iter().map(|it| !it.revents().is_empty()).collect();
        for (feed, is_ready) in feeds.iter_mut().zip(ready) {
            if is_ready {
                feed.is_ready = true;
                canvas.mark_stale(feed.place);
            }
        }
        Ok(())
    }

    fn read(&mut self, canvas: &mut Canvas, area: Rect) -> Result<(), Stop> {
        if canvas.take_stale(area).is_empty() {
            return Ok(());
        }
        for feed in &mut self.feeds {
            let place = feed.place;
            if !feed.is_ready || place.overlap(area).is_empty() {
                continue;
            }
            let stride = place.width as usize * PIXEL_BYTES;
            self.picture.resize(stride * place.height as usize, 0);
            if let Err(error) = feed.pictures.read_exact(&mut self.picture) {
                if self.is_closed.load(Ordering::Acquire) {
                    return Err(Stop("The person at the device ended it.".to_owned()));
                }
                return Err(Stop::lost(error));
            }
            feed.is_ready = false;
            canvas.put(place, &self.picture, stride);
        }
        Ok(())
    }

    fn pointer(&self) -> PointerKind {
        PointerKind::Arrow
    }

    fn overlay(&mut self) -> Option<Overlay> {
        None
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}
