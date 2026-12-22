//! The main monitor, where the notices are.

use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;

#[derive(Debug, Clone, Copy)]
pub struct Room {
    pub corner: PhysicalPosition<i32>,
    pub size: PhysicalSize<u32>,
    pub scale: f64,
}

#[derive(Default)]
pub struct Rooms {
    #[cfg(target_os = "linux")]
    screen: Option<crate::x11::monitor::Monitors>,
}

impl Rooms {
    /// As it is now.
    pub fn main(&mut self, windows: &ActiveEventLoop) -> Option<Room> {
        let main = windows.primary_monitor();
        let main = main.or_else(|| windows.available_monitors().next())?;
        Some(self.measure(Room {
            corner: main.position(),
            size: main.size(),
            scale: main.scale_factor(),
        }))
    }

    #[cfg(not(target_os = "linux"))]
    fn measure(&self, room: Room) -> Room {
        room
    }

    /// On X11 winit keeps the size that the monitor had when it first looked.
    #[cfg(target_os = "linux")]
    fn measure(&mut self, room: Room) -> Room {
        use crate::x11::monitor::Monitors;

        if self.screen.is_none() {
            self.screen = Monitors::open().ok();
        }
        // There is none on Wayland, where the desktop places the notices.
        let Some(place) = self.screen.as_ref().and_then(Monitors::main) else {
            return room;
        };
        Room {
            corner: PhysicalPosition::new(place.x as i32, place.y as i32),
            size: PhysicalSize::new(place.width, place.height),
            ..room
        }
    }
}
