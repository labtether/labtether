//! Counts for the agent app, on a thread of their own: a package manager can take a minute, and
//! the connection to the Hub does not wait for it. Without the app nobody reads them, so a server
//! does not count.

use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use labtether_agent_capabilities::OwnCounts;
use labtether_agent_platform::own_status::Packages;
use tokio::sync::watch;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub packages: Option<Packages>,
    pub containers_running: Option<u32>,
}

/// How often the agent looks for the app where there is none.
const LOOK_FOR_APP: Duration = Duration::from_secs(5 * 60);
const CONTAINERS_EVERY: Duration = Duration::from_secs(30);
/// A device has enough to do when it starts.
const FIRST_PACKAGES: Duration = Duration::from_secs(2 * 60);
const PACKAGES_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Asks for a new count of packages. The thread ends with the last of these.
#[derive(Clone)]
pub struct Recount(Sender<()>);

impl Recount {
    pub fn packages(&self) {
        let _ = self.0.send(());
    }
}

/// The thread that counts, and what it counted last.
pub struct Counted {
    recount: Recount,
    counts: watch::Receiver<Counts>,
}

impl Counted {
    pub fn start(own: OwnCounts) -> Self {
        let (ask, asked) = channel();
        let (tell, counts) = watch::channel(Counts::default());
        let work = move || {
            let count = |packages: bool| Counts {
                packages: packages.then(|| own.packages()).flatten(),
                containers_running: own.containers_running(),
            };
            keep(&asked, &tell, FIRST_PACKAGES, has_app, count);
        };
        let thread = std::thread::Builder::new().name("labtether-counts".to_owned());
        if let Err(error) = thread.spawn(work) {
            log::warn!("nothing is counted for the agent app: {error}");
        }
        Self {
            recount: Recount(ask),
            counts,
        }
    }

    pub fn recount(&self) -> Recount {
        self.recount.clone()
    }

    pub fn follow(&self) -> watch::Receiver<Counts> {
        self.counts.clone()
    }
}

/// `count` also counts the packages when it is given `true`.
fn keep(
    asked: &Receiver<()>,
    tell: &watch::Sender<Counts>,
    first: Duration,
    has_app: impl Fn() -> bool,
    count: impl Fn(bool) -> Counts,
) {
    let mut packages_at = Instant::now() + first;
    loop {
        let is_read = has_app();
        let mut next = Counts::default();
        if is_read {
            let is_due = Instant::now() >= packages_at;
            next = count(is_due);
            if is_due {
                packages_at = Instant::now() + PACKAGES_EVERY;
            } else {
                next.packages.clone_from(&tell.borrow().packages);
            }
        }
        tell.send_if_modified(|counts| {
            let is_new = *counts != next;
            *counts = next;
            is_new
        });
        let pause = if is_read {
            CONTAINERS_EVERY
        } else {
            LOOK_FOR_APP
        };
        match asked.recv_timeout(pause) {
            Ok(()) => packages_at = Instant::now(),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Whether the agent app is installed here.
fn has_app() -> bool {
    if cfg!(target_os = "macos") {
        return Path::new("/Applications/LabTether Agent.app").is_dir();
    }
    let name = format!("labtether-agent-app{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe().is_ok_and(|agent| agent.with_file_name(&name).is_file());
    beside || (cfg!(target_os = "linux") && Path::new("/usr/bin").join(&name).is_file())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// Risk: every server asks its package manager for updates although nobody reads the answer,
    /// or the app still shows the old number after the packages were updated.
    #[test]
    fn packages_are_counted_only_for_the_app_and_again_after_an_update() {
        let asked_twice = || {
            let (ask, asked) = channel();
            ask.send(()).expect("the channel is open");
            asked
        };
        let counted = Cell::new(0);
        let count = |packages: bool| {
            counted.set(counted.get() + u32::from(packages));
            Counts {
                packages: packages.then(|| Packages {
                    source: "apt".to_owned(),
                    updates: 12,
                }),
                containers_running: Some(8),
            }
        };
        let (tell, told) = watch::channel(Counts::default());
        keep(&asked_twice(), &tell, Duration::MAX / 4, || false, count);
        assert_eq!(
            (counted.get(), told.borrow().clone()),
            (0, Counts::default())
        );

        keep(&asked_twice(), &tell, FIRST_PACKAGES, || true, count);
        assert_eq!(counted.get(), 1, "not at the start, and after the update");
        assert_eq!(told.borrow().containers_running, Some(8));
        assert!(told.borrow().packages.is_some());
    }
}
