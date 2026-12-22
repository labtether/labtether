//! Reads the monitors with Desktop Duplication, which gives a picture of a monitor whenever
//! something on it changed. Windows lets a program read each monitor only once at a time, so all
//! viewers share this.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use labtether_agent_windows_sys::screen::{self, Monitor};
use labtether_rfb::Rect;
use windows_capture::dxgi_duplication_api::{
    DxgiDuplicationApi, DxgiDuplicationFormat, Error as Failure,
};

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

/// One monitor.
pub struct View {
    pub place: Rect,
    /// The last picture, and its number. 0 before the first one.
    pub pixels: Vec<u8>,
    pub stride: usize,
    pub number: u64,
    frames: DxgiDuplicationApi,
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
            let handle = windows_capture::monitor::Monitor::from_raw_hmonitor(monitor.handle);
            let formats = [DxgiDuplicationFormat::Bgra8];
            let frames = DxgiDuplicationApi::new_options(handle, &formats);
            Ok(View {
                place: place(monitor),
                pixels: Vec::new(),
                stride: 0,
                number: 0,
                frames: frames.map_err(|error| error.to_string())?,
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
                Ok(true) => {
                    self.count += 1;
                    view.number = self.count;
                }
                Ok(false) => {}
                Err(_) => is_lost = true,
            }
        }
        if is_lost {
            self.views.clear();
        }
    }
}

impl View {
    /// `true` when there is a new picture.
    fn collect(&mut self, most: Duration) -> Result<bool, Failure> {
        let turn = self.frames.duplication_desc().Rotation.0;
        let mut frame = match self.frames.acquire_next_frame(most.as_millis() as u32) {
            Ok(frame) => frame,
            Err(Failure::Timeout) => return Ok(false),
            Err(error) => {
                log::info!("Windows took the screen away: {error}");
                return Err(error);
            }
        };
        // Only the pointer moved.
        if frame.frame_info().LastPresentTime == 0 {
            return Ok(false);
        }
        let (width, height) = (frame.width() as usize, frame.height() as usize);
        let mut pixels = frame.buffer()?;
        let stride = pixels.row_pitch() as usize;
        let pixels: &[u8] = pixels.as_raw_buffer();
        if turn > 1 {
            (self.pixels, self.stride) = turned(pixels, stride, (width, height), turn);
        } else {
            self.pixels.clear();
            self.pixels.extend_from_slice(pixels);
            self.stride = stride;
        }
        Ok(true)
    }
}

/// Windows gives the picture of an upright monitor as if the monitor lay on its side. `turn` is
/// 2, 3 or 4 for one, two or three quarters of a circle.
fn turned(
    pixels: &[u8],
    stride: usize,
    (width, height): (usize, usize),
    turn: i32,
) -> (Vec<u8>, usize) {
    let across = if turn == 3 { width } else { height };
    let mut upright = vec![0; width * height * PIXEL_BYTES];
    for (y, row) in pixels.chunks(stride).take(height).enumerate() {
        for (x, pixel) in row.chunks_exact(PIXEL_BYTES).take(width).enumerate() {
            let (to_x, to_y) = match turn {
                2 => (height - 1 - y, x),
                3 => (width - 1 - x, height - 1 - y),
                _ => (y, width - 1 - x),
            };
            let start = (to_y * across + to_x) * PIXEL_BYTES;
            upright[start..start + PIXEL_BYTES].copy_from_slice(pixel);
        }
    }
    (upright, across * PIXEL_BYTES)
}
