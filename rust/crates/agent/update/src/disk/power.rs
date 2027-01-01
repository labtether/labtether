//! Lets the power fail at a chosen change on the disk, for the tests.

use std::cell::Cell;
use std::io;

thread_local! {
    static LEFT: Cell<Option<u32>> = const { Cell::new(None) };
}

/// From now on `steps` more changes reach the disk of this thread. `None` is all of them.
pub fn lasts(steps: Option<u32>) {
    LEFT.set(steps);
}

pub fn is_out() -> bool {
    LEFT.get() == Some(0)
}

pub fn step() -> io::Result<()> {
    match LEFT.get() {
        None => Ok(()),
        Some(0) => Err(io::Error::other("the power is out")),
        Some(left) => {
            LEFT.set(Some(left - 1));
            Ok(())
        }
    }
}
