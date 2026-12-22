//! The session at the screen of a Windows device.

mod capture;
mod desk;
mod input;

use labtether_agent_platform::screen::Obstacle;
use labtether_agent_windows_sys::session;

use crate::source::{Hands, Source, Stop};

/// The agent looks for a helper only where a person is signed in.
pub fn obstacle() -> Option<Obstacle> {
    None
}

pub fn asks_by_itself() -> bool {
    false
}

/// A session that Windows does not know any more is not shown either.
pub fn is_locked() -> bool {
    session::own().and_then(session::is_locked).unwrap_or(true)
}

pub async fn open(control: bool) -> Result<Source, Stop> {
    let screen = capture::Capture::open()?;
    let hands = control.then(|| Box::new(input::Input::default()) as Box<dyn Hands>);
    Ok(Source {
        screen: Box::new(screen),
        hands,
    })
}

pub mod clipboard {
    use std::convert::Infallible;
    use std::thread;
    use std::time::Duration;

    use labtether_agent_windows_sys::screen::clipboard_number;

    pub struct Changes(u32);

    impl Changes {
        pub fn new() -> Result<Self, Infallible> {
            Ok(Self(clipboard_number()))
        }

        pub fn wait(&mut self, most: Duration) -> bool {
            thread::sleep(most);
            let before = std::mem::replace(&mut self.0, clipboard_number());
            before != self.0
        }
    }
}
