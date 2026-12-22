//! Reads the screen with Desktop Duplication, which gives a picture of a monitor whenever
//! something on it changed.

use std::thread;
use std::time::{Duration, Instant};

use labtether_agent_windows_sys::screen::{self, Monitor, PointerShape};
use labtether_rfb::{Canvas, Overlay, PointerKind, Rect};
use windows_capture::dxgi_duplication_api::{
    DxgiDuplicationApi, DxgiDuplicationFormat, Error as Failure,
};

use crate::source::{Screen, Stop};

const PIXEL_BYTES: usize = 4;
/// One picture of a screen with 60 pictures a second.
const ONE_PICTURE: Duration = Duration::from_millis(16);
/// How long a new monitor may take to give its first picture.
const FIRST_PICTURE: Duration = Duration::from_secs(1);
/// Windows takes the screen away while it asks for a password or changes its size.
const TRY_AGAIN: Duration = Duration::from_millis(250);

pub struct Capture {
    /// Empty while Windows does not let anybody see the screen.
    views: Vec<View>,
    size: (u32, u32),
    monitors: Vec<Rect>,
    /// The corner of the picture on the desktop, which may start left of 0.
    origin: (i32, i32),
    tried: Instant,
}

/// One monitor.
struct View {
    place: Rect,
    frames: DxgiDuplicationApi,
    has_picture: bool,
}

impl Capture {
    pub fn open() -> Result<Self, Stop> {
        let mut capture = Self {
            views: Vec::new(),
            size: (0, 0),
            monitors: Vec::new(),
            origin: (0, 0),
            tried: Instant::now(),
        };
        capture.look_at_layout().map_err(Stop::lost)?;
        Ok(capture)
    }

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
                frames: frames.map_err(|error| error.to_string())?,
                has_picture: false,
            })
        });
        self.views = views.collect::<Result<_, _>>()?;
        Ok(())
    }

    /// Gets what is new on each monitor. `true` when the screen has a new size.
    fn collect(&mut self, canvas: &mut Canvas, most: Duration) -> bool {
        if self.views.is_empty() {
            if self.tried.elapsed() < TRY_AGAIN {
                thread::sleep(most);
                return false;
            }
            // It works again when Windows is done with its question.
            if self.look_at_layout().is_err() {
                self.views.clear();
                return false;
            }
        }
        let is_new = (canvas.width(), canvas.height()) != self.size;
        if is_new {
            *canvas = Canvas::new(self.size.0, self.size.1);
        }
        let share = most / self.views.len().max(1) as u32;
        let results = self
            .views
            .iter_mut()
            .map(|view| view.collect(canvas, share));
        if results.fold(false, |lost, result| lost | result.is_err()) {
            self.views.clear();
        }
        is_new
    }
}

impl View {
    fn collect(&mut self, canvas: &mut Canvas, most: Duration) -> Result<(), Failure> {
        let turn = self.frames.duplication_desc().Rotation.0;
        let mut frame = match self.frames.acquire_next_frame(most.as_millis() as u32) {
            Ok(frame) => frame,
            Err(Failure::Timeout) => return Ok(()),
            Err(error) => {
                log::info!("Windows took the screen away: {error}");
                return Err(error);
            }
        };
        // Only the pointer moved.
        if frame.frame_info().LastPresentTime == 0 {
            return Ok(());
        }
        let (width, height) = (frame.width() as usize, frame.height() as usize);
        let mut pixels = frame.buffer()?;
        let stride = pixels.row_pitch() as usize;
        let pixels: &[u8] = pixels.as_raw_buffer();
        if turn > 1 {
            let (pixels, stride) = turned(pixels, stride, (width, height), turn);
            canvas.put(self.place, &pixels, stride);
        } else {
            canvas.put(self.place, pixels, stride);
        }
        self.has_picture = true;
        Ok(())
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

impl Screen for Capture {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn monitors(&self) -> &[Rect] {
        &self.monitors
    }

    fn wait(&mut self, canvas: &mut Canvas, area: Rect, most: Duration) -> Result<(), Stop> {
        let until = Instant::now() + most;
        let kind = self.pointer();
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let is_new = self.collect(canvas, left.min(ONE_PICTURE));
            if is_new || left.is_zero() || canvas.is_changed(area) || self.pointer() != kind {
                return Ok(());
            }
        }
    }

    /// The pictures are on the canvas already, apart from the first one.
    fn read(&mut self, canvas: &mut Canvas, area: Rect) -> Result<(), Stop> {
        if canvas.take_stale(area).is_empty() {
            return Ok(());
        }
        let until = Instant::now() + FIRST_PICTURE;
        while self.views.iter().any(|view| !view.has_picture) && Instant::now() < until {
            self.collect(canvas, ONE_PICTURE);
        }
        Ok(())
    }

    fn pointer(&self) -> PointerKind {
        let shape = screen::pointer().map(|pointer| pointer.shape);
        match shape.unwrap_or(PointerShape::Other) {
            PointerShape::Other => PointerKind::Arrow,
            PointerShape::Text => PointerKind::Text,
            PointerShape::Hand => PointerKind::Hand,
            PointerShape::Cross => PointerKind::Cross,
            PointerShape::Move => PointerKind::Grab,
            PointerShape::ResizeAcross => PointerKind::ResizeAcross,
            PointerShape::ResizeDown => PointerKind::ResizeDown,
            PointerShape::ResizeFalling => PointerKind::ResizeFalling,
            PointerShape::ResizeRising => PointerKind::ResizeRising,
            PointerShape::NotAllowed => PointerKind::NotAllowed,
        }
    }

    fn overlay(&mut self) -> Option<Overlay> {
        let pointer = screen::pointer()?;
        Some(arrow(pointer.x - self.origin.0, pointer.y - self.origin.1))
    }
}

/// A white arrow with a black line around it.
fn arrow(x: i32, y: i32) -> Overlay {
    const ROWS: [&[u8]; 17] = [
        b"#           ",
        b"##          ",
        b"#.#         ",
        b"#..#        ",
        b"#...#       ",
        b"#....#      ",
        b"#.....#     ",
        b"#......#    ",
        b"#.......#   ",
        b"#........#  ",
        b"#.....##### ",
        b"#..#..#     ",
        b"#.# #..#    ",
        b"##  #..#    ",
        b"#    #..#   ",
        b"     #..#   ",
        b"      ##    ",
    ];
    let pixel = |dot: &u8| match dot {
        b'#' => [0, 0, 0, 0xff],
        b'.' => [0xff; 4],
        _ => [0; 4],
    };
    Overlay {
        x,
        y,
        width: ROWS[0].len() as u32,
        height: ROWS.len() as u32,
        pixels: ROWS.concat().iter().flat_map(pixel).collect(),
    }
}
