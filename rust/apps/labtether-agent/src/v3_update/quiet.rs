//! When the agent may stop for its update.
//!
//! What a restart would break is never cut off: commands of the Hub, package updates, Compose
//! runs and files on their way. If it does not end in time, there is no update. A terminal or a
//! screen that somebody left open holds an update up only for a while. Then it is closed.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use labtether_agent_config::Environment;
use labtether_agent_core::v3_loop::{
    FileReplies, V3CommandExecutor, V3FileService, V3StackService,
};
use labtether_protocol::{
    AGENT_STAYED_BUSY, FileFailure, FileFailureCode, FileRequest, StackRefusal, StackReply,
    StackRequest,
};

use super::Shared;

pub(super) const RESTARTS: &str = "The agent restarts for an update. Try again in a minute.";
const SESSIONS_STAY: Duration = Duration::from_secs(5 * 60);
const BUSY_VARIABLE: &str = "LABTETHER_UPDATE_BUSY_SECS";
/// Longer than the longest Compose run and the longest package update. The Hub waits as long.
const LONGEST_WORK_SECS: u64 = 30 * 60;
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// What an update waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Waits {
    Work,
    Sessions,
}

impl Waits {
    /// The word the Hub gets with a heartbeat.
    pub(super) fn word(self) -> &'static str {
        match self {
            Self::Work => "work",
            Self::Sessions => "sessions",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    Restart,
    Wait(Waits),
    GiveUp,
}

/// How long an update waits for work before it gives up.
pub(super) fn work_limit(env: &Environment) -> Duration {
    let seconds = env.get(BUSY_VARIABLE).and_then(|raw| raw.parse().ok());
    Duration::from_secs(
        seconds
            .unwrap_or(LONGEST_WORK_SECS)
            .clamp(10, LONGEST_WORK_SECS),
    )
}

pub(super) fn next(is_busy: bool, sessions: usize, waited: Duration, limit: Duration) -> Next {
    if is_busy && waited >= limit {
        Next::GiveUp
    } else if is_busy {
        Next::Wait(Waits::Work)
    } else if sessions > 0 && waited < SESSIONS_STAY {
        Next::Wait(Waits::Sessions)
    } else {
        Next::Restart
    }
}

impl Shared {
    /// Waits for the moment to restart. From then on nothing new begins. Returns how many
    /// terminals and screens the restart closes.
    pub(super) fn wait_until_quiet(
        &self,
        device: &impl V3CommandExecutor,
    ) -> Result<usize, String> {
        let (start, limit) = (Instant::now(), work_limit(&self.env));
        let files = device.files();
        let is_busy = || {
            self.working.load(Ordering::SeqCst) > 0
                || files.as_ref().is_some_and(|files| files.is_busy())
        };
        let result = loop {
            let sessions = device.open_sessions();
            if self.stopping.load(Ordering::SeqCst) {
                break Ok(sessions);
            }
            match next(is_busy(), sessions, start.elapsed(), limit) {
                Next::Restart => {
                    self.restarting.store(true, Ordering::SeqCst);
                    // Something can have begun since the look above.
                    if !is_busy() {
                        break Ok(sessions);
                    }
                    self.restarting.store(false, Ordering::SeqCst);
                }
                Next::Wait(waits) => self.set_waits(Some(waits)),
                Next::GiveUp => break Err(AGENT_STAYED_BUSY.to_owned()),
            }
            thread::sleep(LOOK_EVERY);
        };
        self.set_waits(None);
        result
    }

    /// Counts something until the guard is dropped, unless the agent restarts now.
    pub(super) fn begin_work(&self) -> Option<Working<'_>> {
        // Counted before the look at `restarting`, so that nothing starts unnoticed.
        self.working.fetch_add(1, Ordering::SeqCst);
        let working = Working(&self.working);
        (!self.restarting.load(Ordering::SeqCst)).then_some(working)
    }
}

/// Ends also when the work panics.
pub(super) struct Working<'a>(&'a AtomicUsize);

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The files of the device. A request that has begun is counted by the device itself.
pub(super) struct Files {
    pub(super) inner: Arc<dyn V3FileService>,
    pub(super) shared: Arc<Shared>,
}

impl V3FileService for Files {
    fn handle(&self, request_id: String, request: FileRequest, replies: &FileReplies) {
        match self.shared.begin_work() {
            Some(_until_begun) => self.inner.handle(request_id, request, replies),
            None => replies.refuse(
                request_id,
                FileFailure::new(FileFailureCode::Busy, RESTARTS),
            ),
        }
    }

    fn disconnected(&self) {
        self.inner.disconnected();
    }

    fn is_busy(&self) -> bool {
        self.inner.is_busy()
    }
}

/// The Compose stacks of the device.
pub(super) struct Stacks {
    pub(super) inner: Arc<dyn V3StackService>,
    pub(super) shared: Arc<Shared>,
}

impl V3StackService for Stacks {
    fn look(&self) {
        self.inner.look();
    }

    fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    fn answer(&self, request: StackRequest) -> StackReply {
        match self.shared.begin_work() {
            Some(_until_answered) => self.inner.answer(request),
            None => StackReply::Refused {
                code: StackRefusal::Busy,
                message: RESTARTS.to_owned(),
            },
        }
    }
}
