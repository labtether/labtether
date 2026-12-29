//! Reads the screen. The X server says which parts changed, so only those are read.

use std::time::{Duration, Instant};

use labtether_rfb::{Canvas, Overlay, PointerKind, Rect};
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::Event;
use x11rb::protocol::damage::{ConnectionExt as _, ReportLevel};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{ConnectionExt as _, CursorNotifyMask};
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder, Window};
use x11rb::rust_connection::RustConnection;

use super::pointer::Shape;
use super::{Failure, next_event};
use crate::dirty::clip_signed_rect;
use crate::source::{Screen, Stop};

const PIXEL_BYTES: usize = 4;
/// A large picture comes in parts, so that no more than this waits in memory.
const ROWS: u32 = 256;

pub struct Capture {
    conn: RustConnection,
    root: Window,
    damage: u32,
    region: u32,
    size: (u32, u32),
    monitors: Vec<Rect>,
    shape: Shape,
}

impl Capture {
    pub fn open() -> Result<Self, Stop> {
        Self::try_open().map_err(Stop::lost)
    }

    fn try_open() -> Result<Self, Failure> {
        let (conn, screen) = x11rb::connect(None)?;
        let setup = conn.setup();
        let screen = &setup.roots[screen];
        let depths = screen.allowed_depths.iter();
        let mut visuals = depths.flat_map(|depth| &depth.visuals);
        let colours = visuals.find(|visual| visual.visual_id == screen.root_visual);
        let is_blue_first = setup.image_byte_order == ImageOrder::LSB_FIRST
            && colours.is_some_and(|it| (it.red_mask, it.blue_mask) == (0xff_0000, 0xff))
            && setup
                .pixmap_formats
                .iter()
                .any(|it| it.depth == screen.root_depth && it.bits_per_pixel == 32);
        if !is_blue_first {
            return Err("its colours do not have 8 bits each".into());
        }
        let root = screen.root;
        // The server wants to hear which versions the program knows before anything else.
        conn.xfixes_query_version(5, 0)?.reply()?;
        conn.damage_query_version(1, 1)?.reply()?;
        conn.randr_query_version(1, 5)?.reply()?;
        let (damage, region) = (conn.generate_id()?, conn.generate_id()?);
        conn.damage_create(damage, root, ReportLevel::NON_EMPTY)?
            .check()?;
        conn.xfixes_create_region(region, &[])?.check()?;
        conn.xfixes_select_cursor_input(root, CursorNotifyMask::DISPLAY_CURSOR)?
            .check()?;
        let changes = randr::NotifyMask::SCREEN_CHANGE | randr::NotifyMask::CRTC_CHANGE;
        conn.randr_select_input(root, changes)?.check()?;
        let mut capture = Self {
            conn,
            root,
            damage,
            region,
            size: (0, 0),
            monitors: Vec::new(),
            shape: Shape::default(),
        };
        capture.look_at_layout()?;
        capture.shape = Shape::read(&capture.conn)?;
        Ok(capture)
    }

    fn look_at_layout(&mut self) -> Result<(), Failure> {
        let whole = self.conn.get_geometry(self.root)?.reply()?;
        self.size = (whole.width.into(), whole.height.into());
        let whole = Rect {
            x: 0,
            y: 0,
            width: self.size.0,
            height: self.size.1,
        };
        let monitors = self.conn.randr_get_monitors(self.root, true)?.reply()?;
        self.monitors = monitors
            .monitors
            .iter()
            .filter_map(|monitor| {
                clip_signed_rect(
                    i32::from(monitor.x),
                    i32::from(monitor.y),
                    u32::from(monitor.width),
                    u32::from(monitor.height),
                    whole,
                )
            })
            .collect();
        // From left to right, as people count them.
        self.monitors.sort_by_key(|monitor| (monitor.x, monitor.y));
        Ok(())
    }

    fn take_event(
        &mut self,
        event: &Event,
        canvas: &mut Canvas,
        damaged: &mut bool,
    ) -> Result<(), Failure> {
        match event {
            Event::DamageNotify(_) => *damaged = true,
            Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => {
                self.look_at_layout()?;
                self.fit(canvas);
            }
            Event::XfixesCursorNotify(_) => self.shape = Shape::read(&self.conn)?,
            Event::Error(error) => return Err(format!("{error:?}").into()),
            _ => {}
        }
        Ok(())
    }

    /// Subtracts accumulated XDamage once per wakeup and clips signed rects to the screen.
    fn drain_damage(&self, canvas: &mut Canvas) -> Result<(), Failure> {
        self.conn
            .damage_subtract(self.damage, x11rb::NONE, self.region)?;
        let region = self.conn.xfixes_fetch_region(self.region)?.reply()?;
        let bounds = Rect {
            x: 0,
            y: 0,
            width: self.size.0,
            height: self.size.1,
        };
        for part in region.rectangles {
            if let Some(clipped) = clip_signed_rect(
                i32::from(part.x),
                i32::from(part.y),
                u32::from(part.width),
                u32::from(part.height),
                bounds,
            ) {
                canvas.mark_stale(clipped);
            }
        }
        Ok(())
    }

    /// `true` when the screen has a new size.
    fn fit(&self, canvas: &mut Canvas) -> bool {
        let (width, height) = self.size;
        let is_new = (canvas.width(), canvas.height()) != self.size;
        if is_new {
            *canvas = Canvas::new(width, height);
        }
        is_new
    }

    fn try_wait(&mut self, canvas: &mut Canvas, area: Rect, most: Duration) -> Result<(), Failure> {
        let until = Instant::now() + most;
        let kind = self.shape.kind;
        while let Some(event) = next_event(&self.conn, until)? {
            let mut damaged = false;
            self.take_event(&event, canvas, &mut damaged)?;
            // Drain all already-queued events so burst DamageNotify events coalesce into one fetch.
            while let Some(event) = self.conn.poll_for_event()? {
                self.take_event(&event, canvas, &mut damaged)?;
            }
            if damaged {
                self.drain_damage(canvas)?;
            }
            if canvas.is_stale(area) || self.shape.kind != kind {
                break;
            }
        }
        Ok(())
    }

    fn read_part(&self, canvas: &mut Canvas, part: Rect) -> Result<(), ReplyError> {
        let pixels = self.conn.get_image(
            ImageFormat::Z_PIXMAP,
            self.root,
            part.x as i16,
            part.y as i16,
            part.width as u16,
            part.height as u16,
            !0,
        )?;
        let pixels = pixels.reply()?.data;
        canvas.put(part, &pixels, part.width as usize * PIXEL_BYTES);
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
        self.try_wait(canvas, area, most).map_err(Stop::lost)
    }

    fn read(&mut self, canvas: &mut Canvas, area: Rect) -> Result<(), Stop> {
        let bounds = Rect {
            x: 0,
            y: 0,
            width: self.size.0,
            height: self.size.1,
        };
        for rect in canvas.take_stale(area) {
            let rect = rect.overlap(bounds);
            if rect.is_empty() {
                continue;
            }
            for y in (rect.y..rect.bottom()).step_by(ROWS as usize) {
                let part = Rect {
                    y,
                    height: ROWS.min(rect.bottom() - y),
                    ..rect
                };
                let Err(error) = self.read_part(canvas, part) else {
                    continue;
                };
                // The screen became smaller a moment ago.
                self.look_at_layout().map_err(Stop::lost)?;
                if self.fit(canvas) {
                    return Ok(());
                }
                return Err(Stop::lost(error));
            }
        }
        Ok(())
    }

    fn pointer(&self) -> PointerKind {
        self.shape.kind
    }

    fn overlay(&mut self) -> Option<Overlay> {
        let place = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        self.shape.at(place.root_x.into(), place.root_y.into())
    }
}
