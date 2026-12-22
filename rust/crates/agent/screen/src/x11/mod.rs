//! A session of the X server. Any program of the person may see the screen and type there.

mod capture;
pub mod clipboard;
mod input;
mod keys;
pub mod monitor;
mod pointer;

use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use crate::source::{Hands, Source, Stop};

pub fn open(control: bool) -> Result<Source, Stop> {
    let screen = capture::Capture::open()?;
    let hands = if control {
        let input = input::Input::open().map_err(Stop::lost)?;
        Some(Box::new(input) as Box<dyn Hands>)
    } else {
        None
    };
    Ok(Source {
        screen: Box::new(screen),
        hands,
    })
}

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// The next event, or `None` when there is none until then.
fn next_event(conn: &RustConnection, until: Instant) -> Result<Option<Event>, Failure> {
    loop {
        conn.flush()?;
        if let Some(event) = conn.poll_for_event()? {
            return Ok(Some(event));
        }
        let left = until.saturating_duration_since(Instant::now());
        if left < Duration::from_millis(1) {
            return Ok(None);
        }
        let left = Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos().into(),
        };
        let stream = conn.stream().as_fd();
        match poll(
            &mut [PollFd::from_borrowed_fd(stream, PollFlags::IN)],
            Some(&left),
        ) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}
