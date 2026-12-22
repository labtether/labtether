//! Makes the pictures that the viewer asks for, on a thread of its own. Between two of them it
//! sleeps and captures nothing.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use labtether_rfb::{Canvas, Painter, Rect, Takes};

use crate::source::{Screen, Stop};

/// 60 pictures a second are the most.
const SHORTEST: Duration = Duration::from_micros(16_600);
/// How long a wish for another part of the screen may wait while nothing moves.
const WAIT: Duration = Duration::from_millis(100);
/// The pointer moves without a word from the system.
const POINTER_WAIT: Duration = Duration::from_millis(40);

/// What the viewer wants to see next.
pub struct Look {
    pub area: Rect,
    pub only_changes: bool,
    pub takes: Takes,
}

/// `send` gives a picture to the viewer, and says whether there still is one.
pub fn run(
    mut screen: Box<dyn Screen>,
    looks: &Receiver<Look>,
    send: impl Fn(Vec<u8>) -> bool,
) -> Result<(), Stop> {
    let (width, height) = screen.size();
    let mut canvas = Canvas::new(width, height);
    let mut painter = Painter::new((width, height));
    while let Ok(mut look) = looks.recv() {
        prepare(&look, &mut canvas);
        let (picture, busy) = loop {
            loop {
                match looks.try_recv() {
                    Ok(newer) => look = newer,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
                prepare(&look, &mut canvas);
            }
            let with_pointer = look.takes.needs_pointer();
            if !canvas.is_stale(look.area) && !canvas.is_changed(look.area) {
                let most = if with_pointer { POINTER_WAIT } else { WAIT };
                screen.wait(&mut canvas, look.area, most)?;
            }
            let start = Instant::now();
            screen.read(&mut canvas, look.area)?;
            canvas.set_overlay(if with_pointer { screen.overlay() } else { None });
            let monitors = screen.monitors();
            let pointer = screen.pointer();
            let picture = painter.update(&mut canvas, look.area, monitors, pointer, look.takes);
            if let Some(picture) = picture {
                break (picture, start.elapsed());
            }
        };
        if !send(picture) {
            return Ok(());
        }
        // At most half of the time goes into pictures, so that the device stays usable.
        thread::sleep(busy.max(SHORTEST.saturating_sub(busy)));
    }
    Ok(())
}

fn prepare(look: &Look, canvas: &mut Canvas) {
    if !look.only_changes {
        canvas.mark_changed(look.area);
    }
}
