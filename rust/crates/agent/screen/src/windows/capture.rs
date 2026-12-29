//! What one viewer has seen of the monitors, and the pointer on top.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use labtether_agent_windows_sys::input;
use labtether_agent_windows_sys::screen::{self, PointerShape};
use labtether_rfb::{Canvas, Overlay, PointerKind, Rect};

use super::desk::{self, Desk};
use crate::source::{Screen, Stop};

/// One picture of a screen with 60 pictures a second.
const ONE_PICTURE: Duration = Duration::from_millis(16);
/// How long a new monitor may take to give its first picture.
const FIRST_PICTURE: Duration = Duration::from_secs(1);
/// The shortest time that Windows offers for turning the monitors off is a minute.
const STAY_ON: Duration = Duration::from_secs(20);

pub struct Capture {
    desk: Arc<Mutex<Desk>>,
    size: (u32, u32),
    monitors: Vec<Rect>,
    origin: (i32, i32),
    /// The number of the last picture on the canvas.
    seen: u64,
    has_all: bool,
    kept_on: Instant,
}

impl Capture {
    pub fn open() -> Result<Self, Stop> {
        // The picture of a monitor that is off is black.
        input::wake();
        screen::stay_on();
        let shared = desk::open().map_err(Stop::lost)?;
        let desk = desk::lock(&shared);
        let (size, monitors, origin) = (desk.size, desk.monitors.clone(), desk.origin);
        drop(desk);
        Ok(Self {
            desk: shared,
            size,
            monitors,
            origin,
            seen: 0,
            has_all: false,
            kept_on: Instant::now(),
        })
    }

    /// Gets what is new on each monitor. `true` when the screen has a new size.
    fn collect(&mut self, canvas: &mut Canvas, most: Duration) -> bool {
        let mut desk = desk::lock(&self.desk);
        if !desk.is_there() {
            drop(desk);
            thread::sleep(most);
            return false;
        }
        let is_new = (canvas.width(), canvas.height()) != desk.size;
        if is_new {
            *canvas = Canvas::new(desk.size.0, desk.size.1);
            self.seen = 0;
        }
        self.size = desk.size;
        self.origin = desk.origin;
        self.monitors.clone_from(&desk.monitors);
        // Another viewer may have got a picture that this one has not seen.
        if desk.count == self.seen {
            desk.collect(most);
        }
        for view in desk.views.iter().filter(|view| view.number > self.seen) {
            match view.history.since(self.seen) {
                Some(dirty) if !dirty.is_empty() => {
                    canvas.put_dirty(view.place, &view.pixels, view.stride, &dirty);
                }
                Some(_) => {}
                None => {
                    canvas.put(view.place, &view.pixels, view.stride);
                }
            }
        }
        self.seen = desk.count;
        self.has_all = desk.views.iter().all(|view| view.number > 0);
        is_new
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
        if self.kept_on.elapsed() >= STAY_ON {
            screen::stay_on();
            self.kept_on = Instant::now();
        }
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

    /// The pictures are on the canvas already, apart from the first one or any queued frame
    /// before a non-incremental refresh.
    fn read(&mut self, canvas: &mut Canvas, area: Rect) -> Result<(), Stop> {
        self.collect(canvas, Duration::ZERO);
        if canvas.take_stale(area).is_empty() {
            return Ok(());
        }
        let until = Instant::now() + FIRST_PICTURE;
        while !self.has_all && Instant::now() < until {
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
