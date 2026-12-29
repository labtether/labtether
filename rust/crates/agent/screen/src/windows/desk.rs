//! Reads the monitors with Desktop Duplication, reusing one D3D11 staging texture per monitor
//! and copying only DXGI dirty + move-destination rectangles whenever possible. Windows lets a
//! program read each monitor only once at a time, so all viewers share this.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use labtether_agent_windows_sys::duplication::{
    AcquireOutcome, AcquiredFrame, Duplication, FrameData,
};
use labtether_agent_windows_sys::screen::{self, Monitor};
use labtether_rfb::Rect;

use crate::dirty::{DirtyRing, blit_rotated_crop, rotate_rect, upright_size};

const PIXEL_BYTES: usize = 4;
/// Windows takes the screen away while it asks for a password or changes its size.
const TRY_AGAIN: Duration = Duration::from_millis(250);
const LET_GO: Duration = Duration::from_millis(100);

static OPEN: Mutex<Weak<Mutex<Desk>>> = Mutex::new(Weak::new());

/// All monitors together.
pub struct Desk {
    /// Empty while Windows does not let anybody see the screen.
    pub views: Vec<View>,
    pub size: (u32, u32),
    pub monitors: Vec<Rect>,
    /// The corner of the picture on the desktop, which may start left of 0.
    pub origin: (i32, i32),
    /// How many pictures came so far.
    pub count: u64,
    tried: Instant,
}

/// One monitor's persistent upright BGRA buffer and recent dirty-rect delta history.
pub struct View {
    pub place: Rect,
    /// Persistent upright BGRA pixels (`place.width * place.height * 4`).
    pub pixels: Vec<u8>,
    pub stride: usize,
    pub number: u64,
    pub history: DirtyRing,
    dupl: Duplication,
}

/// The monitors that others watch already, or else opens them.
pub fn open() -> Result<Arc<Mutex<Desk>>, String> {
    let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(desk) = open.upgrade() {
        return Ok(desk);
    }
    let mut desk = Desk {
        views: Vec::new(),
        size: (0, 0),
        monitors: Vec::new(),
        origin: (0, 0),
        count: 0,
        tried: Instant::now(),
    };
    if desk.look_at_layout().is_err() {
        // A viewer who left may still hold them for a moment.
        thread::sleep(LET_GO);
        desk.look_at_layout()?;
    }
    let desk = Arc::new(Mutex::new(desk));
    *open = Arc::downgrade(&desk);
    Ok(desk)
}

pub fn lock(desk: &Mutex<Desk>) -> MutexGuard<'_, Desk> {
    desk.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    fn look_at_layout(&mut self) -> Result<(), String> {
        self.tried = Instant::now();
        self.views.clear();
        let mut found = screen::monitors().map_err(|error| error.to_string())?;
        // From left to right, as people count them.
        found.sort_by_key(|monitor| (monitor.left, monitor.top));
        let edge = |side: fn(&Monitor) -> i32| found.iter().map(side);
        let (Some(left), Some(top), Some(right), Some(bottom)) = (
            edge(|it| it.left).min(),
            edge(|it| it.top).min(),
            edge(|it| it.right).max(),
            edge(|it| it.bottom).max(),
        ) else {
            return Err("there is no monitor".to_owned());
        };
        self.origin = (left, top);
        self.size = (right.abs_diff(left), bottom.abs_diff(top));
        let place = |monitor: &Monitor| Rect {
            x: monitor.left.abs_diff(left),
            y: monitor.top.abs_diff(top),
            width: monitor.right.abs_diff(monitor.left),
            height: monitor.bottom.abs_diff(monitor.top),
        };
        self.monitors = found.iter().map(place).collect();
        let views = found.iter().map(|monitor| -> Result<View, String> {
            let dupl = Duplication::open(monitor.handle)?;
            Ok(View {
                place: place(monitor),
                pixels: Vec::new(),
                stride: 0,
                number: 0,
                history: DirtyRing::default(),
                dupl,
            })
        });
        self.views = views.collect::<Result<_, _>>()?;
        Ok(())
    }

    /// Whether there are pictures. It works again when Windows is done with its question.
    pub fn is_there(&mut self) -> bool {
        if self.views.is_empty()
            && self.tried.elapsed() >= TRY_AGAIN
            && self.look_at_layout().is_err()
        {
            self.views.clear();
        }
        !self.views.is_empty()
    }

    /// Gets what is new on each monitor.
    pub fn collect(&mut self, most: Duration) {
        let share = most / self.views.len().max(1) as u32;
        let mut is_lost = false;
        for view in &mut self.views {
            match view.collect(share) {
                Ok(Some(dirty)) => {
                    self.count += 1;
                    view.number = self.count;
                    view.history.push(self.count, dirty);
                }
                Ok(None) => {}
                Err(why) => {
                    log::info!("Windows took the screen away: {why}");
                    is_lost = true;
                }
            }
        }
        if is_lost {
            self.views.clear();
        }
    }
}

impl View {
    /// Returns `Ok(Some(dirty_rects_or_full))` when a new frame arrived, `Ok(None)` on no change.
    fn collect(&mut self, most: Duration) -> Result<Option<Option<Vec<Rect>>>, String> {
        let frame = match self.dupl.acquire(most.as_millis() as u32) {
            AcquireOutcome::Frame(frame) => frame,
            AcquireOutcome::NoChange => return Ok(None),
            AcquireOutcome::Lost(why) => return Err(why),
        };
        Ok(Some(self.apply(frame)))
    }

    fn apply(&mut self, frame: AcquiredFrame) -> Option<Vec<Rect>> {
        let (uw, uh) = upright_size(frame.width, frame.height, frame.rotation);
        let needed_stride = uw as usize * PIXEL_BYTES;
        let needed_bytes = uh as usize * needed_stride;
        let resized = self.stride != needed_stride || self.pixels.len() != needed_bytes;
        if resized {
            self.pixels.resize(needed_bytes, 0);
            self.stride = needed_stride;
            self.history.clear();
        }

        match frame.data {
            FrameData::Full { stride, pixels } => {
                let whole = Rect {
                    x: 0,
                    y: 0,
                    width: frame.width,
                    height: frame.height,
                };
                blit_rotated_crop(
                    &mut self.pixels,
                    self.stride,
                    (frame.width, frame.height),
                    whole,
                    &pixels,
                    stride,
                    frame.rotation,
                );
                None
            }
            FrameData::Crops(crops) => {
                let mut upright_dirty = Vec::with_capacity(crops.len());
                for crop in crops {
                    let src_rect = Rect {
                        x: crop.rect.x,
                        y: crop.rect.y,
                        width: crop.rect.width,
                        height: crop.rect.height,
                    };
                    blit_rotated_crop(
                        &mut self.pixels,
                        self.stride,
                        (frame.width, frame.height),
                        src_rect,
                        &crop.pixels,
                        crop.stride,
                        frame.rotation,
                    );
                    upright_dirty.push(rotate_rect(
                        src_rect,
                        (frame.width, frame.height),
                        frame.rotation,
                    ));
                }
                if resized { None } else { Some(upright_dirty) }
            }
        }
    }
}
