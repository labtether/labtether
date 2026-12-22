//! tokio, on one more thread for each piece of work.

use std::thread;

pub(crate) use tokio::spawn;
pub(crate) use tokio::task::{AbortHandle, JoinSet};

pub(crate) mod time {
    /// Between two questions of a page that is on screen.
    pub(crate) use tokio::time::sleep as pause;
    pub(crate) use tokio::time::*;
}

/// Runs `work` on a thread called `name`, and `failed` there when it cannot begin. Everything
/// that `work` spawned ends with it.
pub(crate) fn start<F: Future<Output = ()>>(
    name: &str,
    work: impl FnOnce() -> F + Send + 'static,
    failed: impl FnOnce() + Send + 'static,
) {
    let run = move || {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        match runtime.enable_all().build() {
            Ok(runtime) => runtime.block_on(work()),
            Err(_) => failed(),
        }
    };
    // Without a thread the channels in `work` close.
    let _ = thread::Builder::new().name(name.to_owned()).spawn(run);
}
