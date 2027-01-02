//! What the helper needs from the system it runs on.

use std::fmt;
use std::time::Duration;

use labtether_agent_platform::screen::Obstacle;
use labtether_rfb::{Canvas, KeyPress, Overlay, PointerKind, Rect};

#[cfg(target_os = "macos")]
use crate::macos as system;
#[cfg(target_os = "windows")]
use crate::windows as system;
#[cfg(target_os = "linux")]
use linux as system;

/// All monitors of the device, as one picture.
pub trait Screen: Send {
    fn size(&self) -> (u32, u32);

    /// Where each monitor lies on the picture.
    fn monitors(&self) -> &[Rect];

    /// Waits until something new is on `area`, or `most` is over, and marks on the canvas what
    /// has to be read again. The canvas is a new one when the screen has a new size.
    fn wait(&mut self, canvas: &mut Canvas, area: Rect, most: Duration) -> Result<(), Stop>;

    /// Reads what is marked in `area`.
    fn read(&mut self, canvas: &mut Canvas, area: Rect) -> Result<(), Stop>;

    /// What the pointer looks like, for a viewer who moves it.
    fn pointer(&self) -> PointerKind;

    /// The pointer as a picture, for a viewer who only watches. `None` when it is hidden, or in
    /// the picture already.
    fn overlay(&mut self) -> Option<Overlay>;
}

/// The mouse and the keyboard. What is still down when they are dropped goes up.
pub trait Hands: Send {
    fn press(&mut self, key: KeyPress);

    /// One bit for each button: left, middle, right, wheel up, down, left and right.
    fn point(&mut self, buttons: u8, x: u32, y: u32);
}

pub struct Source {
    pub screen: Box<dyn Screen>,
    /// `None` when the person only watches.
    pub hands: Option<Box<dyn Hands>>,
}

/// Why there is no picture any more, in words for the person who watches. They have to fit into
/// 123 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop(pub String);

impl Stop {
    /// The reason goes to the log of the helper, and the person gets the outcome.
    pub fn lost(why: impl fmt::Display) -> Self {
        log::warn!("the screen cannot be read: {why}");
        Self("The screen of this device cannot be shown.".to_owned())
    }
}

/// What stops this session from being shown, apart from a lock.
pub fn obstacle() -> Option<Obstacle> {
    system::obstacle()
}

/// Whether the helper cannot open a window here, not even for the question.
pub fn misses_library() -> bool {
    #[cfg(target_os = "linux")]
    return system::misses_library();
    #[cfg(not(target_os = "linux"))]
    false
}

/// Whether the system itself asks the person at the device each time.
pub fn asks_by_itself() -> bool {
    system::asks_by_itself()
}

/// Whether the system lets this program use mouse and keyboard. Only macOS says it beforehand.
pub fn may_control() -> Option<bool> {
    #[cfg(target_os = "macos")]
    return Some(system::may_control());
    #[cfg(not(target_os = "macos"))]
    None
}

/// Gets ready. Nothing is captured before the first [`Screen::read`].
pub async fn open(control: bool) -> Result<Source, Stop> {
    system::open(control).await
}

/// Linux has two kinds of sessions.
#[cfg(target_os = "linux")]
mod linux {
    use labtether_agent_platform::screen::Obstacle;
    use xkbcommon_dl::x11::xkbcommon_x11_option;
    use xkbcommon_dl::xkbcommon_option;

    use super::{Source, Stop};
    use crate::{wayland, x11};

    /// The desktop portal does.
    pub fn asks_by_itself() -> bool {
        is_wayland()
    }

    fn is_wayland() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty())
    }

    /// winit loads both when it opens its first window, and gives up the program without them.
    pub fn misses_library() -> bool {
        xkbcommon_option().is_none() || (!is_wayland() && xkbcommon_x11_option().is_none())
    }

    pub fn obstacle() -> Option<Obstacle> {
        if misses_library() {
            Some(Obstacle::NoLibrary)
        } else if is_wayland() {
            wayland::obstacle()
        } else {
            None
        }
    }

    pub async fn open(control: bool) -> Result<Source, Stop> {
        if is_wayland() {
            return wayland::open(control).await;
        }
        x11::open(control)
    }
}
