//! An update of the agent and a change of a Compose stack never run at the same time: the
//! restart would cut Compose off halfway.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use labtether_agent_core::v3_loop::V3StackService;
use labtether_protocol::{StackRefusal, StackReply, StackRequest};

/// Longest an update waits for Compose. The Hub waits longer for its answer.
pub(super) const LONGEST_STACK: Duration = Duration::from_secs(30 * 60);
const LOOK_EVERY: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct StackGate {
    changing: AtomicUsize,
    /// No new change starts.
    closed: AtomicBool,
}

/// While this is held, no stack is changed.
pub(super) struct Closed(Arc<StackGate>);

impl Drop for Closed {
    fn drop(&mut self) {
        self.0.closed.store(false, Ordering::SeqCst);
    }
}

/// Counts a change until it has ended, also when it panics.
struct Changing<'a>(&'a AtomicUsize);

impl Drop for Changing<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Lets no new change of a stack start, and waits for those that run.
pub(super) fn close(gate: &Arc<StackGate>, limit: Duration) -> Result<Closed, String> {
    if gate.closed.swap(true, Ordering::SeqCst) {
        return Err("The agent is already being updated.".to_owned());
    }
    let closed = Closed(Arc::clone(gate));
    let deadline = Instant::now() + limit;
    while gate.changing.load(Ordering::SeqCst) > 0 {
        if Instant::now() >= deadline {
            return Err("Docker Compose is still changing a stack on this device.".to_owned());
        }
        thread::sleep(LOOK_EVERY);
    }
    Ok(closed)
}

/// The stacks of the device, closed for changes while the agent is updated.
pub(super) struct GatedStacks {
    pub inner: Arc<dyn V3StackService>,
    pub gate: Arc<StackGate>,
}

const fn is_change(request: &StackRequest) -> bool {
    !matches!(
        request,
        StackRequest::List
            | StackRequest::Text { .. }
            | StackRequest::Output { .. }
            | StackRequest::Check { .. }
    )
}

impl V3StackService for GatedStacks {
    fn look(&self) {
        self.inner.look();
    }

    fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    fn answer(&self, request: StackRequest) -> StackReply {
        if !is_change(&request) {
            return self.inner.answer(request);
        }
        // Counted before the look at `closed`, so that no change starts unnoticed.
        self.gate.changing.fetch_add(1, Ordering::SeqCst);
        let _changing = Changing(&self.gate.changing);
        if self.gate.closed.load(Ordering::SeqCst) {
            return StackReply::Refused {
                code: StackRefusal::Busy,
                message: "The agent is being updated. Try again in a few minutes.".to_owned(),
            };
        }
        self.inner.answer(request)
    }
}
