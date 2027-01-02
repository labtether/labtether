//! The session of the person who has the screen of a Mac.

mod capture;
mod input;

use std::sync::Once;

use labtether_agent_macos_sys::session;
use labtether_agent_platform::screen::Obstacle;

use crate::source::{Hands, Source, Stop};

const NO_CONTROL: &str = "This Mac lets LabTether only show its screen. Privacy & Security > Accessibility allows control.";

/// macOS wants the person to allow it in System Settings, and asks them once.
pub fn obstacle() -> Option<Obstacle> {
    static ASK: Once = Once::new();
    if session::may_record_screen() {
        return None;
    }
    ASK.call_once(session::ask_to_record_screen);
    Some(Obstacle::NoPermission)
}

/// Only looks. macOS asks the person when somebody wants to control the screen.
pub fn may_control() -> bool {
    session::may_control()
}

pub fn asks_by_itself() -> bool {
    false
}

pub fn is_locked() -> bool {
    session::is_locked()
}

pub async fn open(control: bool) -> Result<Source, Stop> {
    if control && !session::may_control() {
        session::ask_to_control();
        return Err(Stop(NO_CONTROL.to_owned()));
    }
    let hands = control.then(|| Box::new(input::Input::default()) as Box<dyn Hands>);
    let screen = tokio::task::spawn_blocking(move || capture::Capture::open(!control));
    Ok(Source {
        screen: Box::new(screen.await.map_err(Stop::lost)??),
        hands,
    })
}

pub mod clipboard {
    use std::convert::Infallible;
    use std::thread;
    use std::time::Duration;

    use labtether_agent_macos_sys::session::clipboard_number;

    pub struct Changes(isize);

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
