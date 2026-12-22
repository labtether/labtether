//! Asks the X server where the main monitor is.

use labtether_rfb::Rect;
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::Window;
use x11rb::rust_connection::RustConnection;

use super::Failure;

pub struct Monitors {
    conn: RustConnection,
    root: Window,
}

impl Monitors {
    pub fn open() -> Result<Self, Failure> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        Ok(Self { conn, root })
    }

    /// The first one when the person has chosen none.
    pub fn main(&self) -> Option<Rect> {
        let found = self.conn.randr_get_monitors(self.root, true).ok()?;
        let found = found.reply().ok()?.monitors;
        let main = found.iter().find(|monitor| monitor.primary);
        let main = main.or(found.first())?;
        Some(Rect {
            x: main.x.max(0) as u32,
            y: main.y.max(0) as u32,
            width: main.width.into(),
            height: main.height.into(),
        })
    }
}
