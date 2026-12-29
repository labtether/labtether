//! The displays of a Mac as one picture, in points: a display with small pixels gives one for
//! each four of them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use labtether_agent_macos_sys::screen::{
    self, Display, Picture, PictureContent, Pictures, Stopped, Stream,
};
use labtether_rfb::{Canvas, Overlay, PointerKind, Rect};

use crate::source::{Screen, Stop};

const ENDED: &str = "The person at the device ended it.";
const FIRST_PICTURE: Duration = Duration::from_secs(2);
/// How often to look for a display that came, went or moved.
const LOOK_EVERY: Duration = Duration::from_secs(1);

pub struct Capture {
    /// macOS draws the pointer into the picture, for a viewer who only watches.
    shows_pointer: bool,
    displays: Vec<Display>,
    monitors: Vec<Rect>,
    size: (u32, u32),
    /// Which displays gave a picture already.
    seen: Vec<bool>,
    pictures: Arc<Pictures>,
    _streams: Vec<Stream>,
    looked: Instant,
}

impl Capture {
    pub fn open(shows_pointer: bool) -> Result<Self, Stop> {
        let displays = displays()?;
        let edge = |side: fn(&Display) -> f64| displays.iter().map(side);
        let left = edge(|it| it.left).reduce(f64::min).unwrap_or(0.0);
        let top = edge(|it| it.top).reduce(f64::min).unwrap_or(0.0);
        let right = edge(|it| it.left + it.width)
            .reduce(f64::max)
            .unwrap_or(0.0);
        let bottom = edge(|it| it.top + it.height)
            .reduce(f64::max)
            .unwrap_or(0.0);
        let place = |display: &Display| Rect {
            x: (display.left - left) as u32,
            y: (display.top - top) as u32,
            width: display.width as u32,
            height: display.height as u32,
        };
        let pictures = Arc::<Pictures>::default();
        let numbered = displays.iter().enumerate();
        let streams = numbered
            .map(|(index, display)| Stream::start(display, index, shows_pointer, &pictures))
            .collect::<Result<Vec<_>, _>>()
            .map_err(Stop::lost)?;
        Ok(Self {
            shows_pointer,
            monitors: displays.iter().map(place).collect(),
            size: ((right - left) as u32, (bottom - top) as u32),
            seen: vec![false; displays.len()],
            displays,
            pictures,
            _streams: streams,
            looked: Instant::now(),
        })
    }

    fn collect(&mut self, canvas: &mut Canvas, most: Duration) -> Result<(), Stop> {
        let pictures = self.pictures.wait(most).map_err(|stopped| match stopped {
            Stopped::ByPerson => Stop(ENDED.to_owned()),
            Stopped::Failed(why) => Stop::lost(why),
        })?;
        for (index, picture) in pictures {
            let Picture {
                width,
                height,
                content,
            } = picture;
            let place = self.monitors[index];
            // macOS says how large the picture is, and that has to fit.
            if (width, height) != (place.width as usize, place.height as usize) {
                continue;
            }
            match content {
                PictureContent::Full { stride, pixels } => {
                    canvas.put(place, &pixels, stride);
                }
                PictureContent::Patches(patches) => {
                    for patch in patches {
                        let dst = Rect {
                            x: place.x + patch.x,
                            y: place.y + patch.y,
                            width: patch.width,
                            height: patch.height,
                        };
                        canvas.put(dst, &patch.pixels, patch.stride);
                    }
                }
            }
            self.seen[index] = true;
        }
        Ok(())
    }
}

/// From left to right, as people count them.
fn displays() -> Result<Vec<Display>, Stop> {
    let mut displays = screen::displays().map_err(Stop::lost)?;
    if displays.is_empty() {
        return Err(Stop::lost("there is no display"));
    }
    displays.sort_by(|a, b| a.left.total_cmp(&b.left).then(a.top.total_cmp(&b.top)));
    Ok(displays)
}

impl Screen for Capture {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn monitors(&self) -> &[Rect] {
        &self.monitors
    }

    fn wait(&mut self, canvas: &mut Canvas, area: Rect, most: Duration) -> Result<(), Stop> {
        if self.looked.elapsed() >= LOOK_EVERY {
            self.looked = Instant::now();
            if displays()? != self.displays {
                *self = Self::open(self.shows_pointer)?;
                *canvas = Canvas::new(self.size.0, self.size.1);
                return Ok(());
            }
        }
        let until = Instant::now() + most;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            self.collect(canvas, left)?;
            if left.is_zero() || canvas.is_changed(area) {
                return Ok(());
            }
        }
    }

    /// The pictures are on the canvas already, apart from the first one or any newly arrived
    /// frames before a non-incremental refresh.
    fn read(&mut self, canvas: &mut Canvas, area: Rect) -> Result<(), Stop> {
        self.collect(canvas, Duration::ZERO)?;
        if canvas.take_stale(area).is_empty() {
            return Ok(());
        }
        let until = Instant::now() + FIRST_PICTURE;
        while self.seen.contains(&false) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            self.collect(canvas, left)?;
        }
        Ok(())
    }

    /// macOS tells nobody what the pointer of another program looks like.
    fn pointer(&self) -> PointerKind {
        PointerKind::Arrow
    }

    fn overlay(&mut self) -> Option<Overlay> {
        None
    }
}
