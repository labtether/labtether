//! Ends commands from another thread. When the agent stops or loses the Hub, nobody waits for
//! the result any more, and a command must not go on without its time limit being watched.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[cfg(unix)]
use labtether_agent_platform::process;

/// Ends every command that was started with it, and each one that is started later.
#[derive(Debug, Clone, Default)]
pub struct CommandStop(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    stopped: bool,
    /// The process groups that have not been reaped. Once one is, its number can belong to
    /// another process.
    #[cfg(unix)]
    groups: Vec<u32>,
}

impl CommandStop {
    pub fn stop(&self) {
        let mut state = self.lock();
        state.stopped = true;
        #[cfg(unix)]
        for group in &state.groups {
            let _ = process::kill_group(*group);
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.lock().stopped
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes in the process group of a started command until the answer is dropped. That must
    /// happen before the command is reaped.
    #[cfg(unix)]
    pub(crate) fn watch(&self, group: u32) -> Watched<'_> {
        let mut state = self.lock();
        state.groups.push(group);
        if state.stopped {
            let _ = process::kill_group(group);
        }
        Watched { stop: self, group }
    }
}

#[cfg(unix)]
pub(crate) struct Watched<'a> {
    stop: &'a CommandStop,
    group: u32,
}

#[cfg(unix)]
impl Drop for Watched<'_> {
    fn drop(&mut self) {
        let mut state = self.stop.lock();
        state.groups.retain(|group| *group != self.group);
    }
}
