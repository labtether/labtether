//! What an agent does with an open update when it starts, and when it connects.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::swap::{Companion, Installed, Swap};
use crate::{Layout, Outcome, Record, disk, guard, record, start};

/// Where this program stands when it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// No update is open. The outcome of the latest one, if there was any.
    Settled(Option<Outcome>),
    /// This is the new program. It has to connect to the Hub in time.
    OnTrial(Box<Record>),
}

/// Looks at the record of the latest update and ends it when this is the earlier program.
pub fn look(layout: &Layout) -> Start {
    let Some(mut record) = Record::read(layout) else {
        if layout.folder().is_dir() {
            record::clean(layout);
        }
        return Start::Settled(None);
    };
    if record.is_open() {
        let running = disk::sha256_of(layout.program()).ok();
        let previous_waits = layout.previous().exists();
        if running.as_ref() == Some(&record.new_sha256) && previous_waits {
            return Start::OnTrial(Box::new(record));
        }
        let problem = if running.as_ref() == Some(&record.new_sha256) {
            // It was confirmed, but the record could not be written then.
            None
        } else if running.as_ref() != Some(&record.old_sha256) {
            Some("Another agent was installed meanwhile.".to_owned())
        } else if record.problem.is_some() {
            record.problem.clone()
        } else if record.starts == 0 {
            Some("The service did not swap in the new agent. Run the installer again.".to_owned())
        } else {
            Some(format!(
                "It stopped {} times before it connected to the Hub.",
                record.starts.min(guard::MAX_STARTS)
            ))
        };
        record.end(problem);
        if let Err(err) = record.write(layout) {
            log::warn!("{}", disk::explain(&err, &layout.record()));
        }
    }
    match match_others(layout, &record) {
        Ok(()) => record::clean(layout),
        // Its files stay, so that the next start can try again.
        Err(err) => {
            log::error!("the screen helper or the app has another version than the agent: {err}")
        }
    }
    Start::Settled(record.ended)
}

/// The guard leaves all programs with the same version. This is for a disk that failed then.
fn match_others(layout: &Layout, record: &Record) -> Result<(), String> {
    let mut others = Companion::all(layout, record);
    others.retain(Companion::has_files);
    if others.is_empty() {
        return Ok(());
    }
    match Swap::agent(layout, record).installed() {
        Installed::New => others.iter().try_for_each(Companion::bring_in),
        Installed::Old => others
            .iter()
            .try_for_each(|other| other.prepare_back().and_then(|()| other.put_back())),
        Installed::Other | Installed::Missing => Ok(()),
    }
}

/// The new program works: it is connected to the Hub. The earlier one is removed.
pub fn confirm(layout: &Layout, record: &Record) -> Outcome {
    let mut record = record.clone();
    let outcome = record.end(None);
    if let Err(err) = record.write(layout) {
        // Without `previous` the guard no longer runs, and `look` reads this as confirmed.
        log::warn!("{}", disk::explain(&err, &layout.record()));
        if start::is_from(&layout.previous()) {
            // There it still runs, and needs the files to go back.
            return outcome;
        }
    }
    record::clean(layout);
    outcome
}

/// Ends an update before anything was replaced.
pub fn cancel(layout: &Layout, problem: &str) {
    if let Some(mut record) = Record::read(layout) {
        record.end(Some(problem.to_owned()));
        if let Err(err) = record.write(layout) {
            log::warn!("{}", disk::explain(&err, &layout.record()));
            let _ = disk::remove(&layout.record());
        }
        record::clean(layout);
    }
}

/// The new program did not get through. The guard goes back at the next start.
pub fn give_up(layout: &Layout, record: &Record, problem: &str) {
    let mut record = record.clone();
    record.problem = Some(problem.to_owned());
    if let Err(err) = record.write(layout) {
        // Then the guard goes back after the last start that is allowed.
        log::warn!("{}", disk::explain(&err, &layout.record()));
    }
}

/// A new program that connects and stops again a moment later did not get through.
pub const STAY_CONNECTED: Duration = Duration::from_secs(10);
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// The connection of the new program, as it is told.
#[derive(Debug, Default)]
struct Link {
    connected_at: Option<Instant>,
    /// Why the latest attempt to connect failed.
    error: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Wait,
    Works,
    GiveUp(String),
}

impl Link {
    fn verdict(&self, now: Instant, deadline: Instant, limit: Duration) -> Verdict {
        match self.connected_at {
            Some(since) if now.saturating_duration_since(since) >= STAY_CONNECTED => Verdict::Works,
            Some(_) => Verdict::Wait,
            None if now < deadline => Verdict::Wait,
            None => {
                let seconds = limit.as_secs();
                let mut problem =
                    format!("It did not connect to the Hub within {seconds} seconds.");
                if let Some(error) = &self.error {
                    problem = format!("{problem} {error}");
                }
                Verdict::GiveUp(problem)
            }
        }
    }
}

/// Follows the connection of a new program and ends its update.
#[derive(Debug, Clone, Default)]
pub struct Watch(Arc<Mutex<Link>>);

impl Watch {
    fn link(&self) -> MutexGuard<'_, Link> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn connected(&self) {
        let mut link = self.link();
        link.connected_at.get_or_insert_with(Instant::now);
        link.error = None;
    }

    pub fn disconnected(&self, error: Option<String>) {
        let mut link = self.link();
        link.connected_at = None;
        if error.is_some() {
            link.error = error;
        }
    }

    /// Starts a thread of its own, so that it also works when the rest of the program hangs.
    /// `ended` hears that the update worked. A program that did not get through is stopped, and
    /// the service starts the earlier one.
    pub fn start(
        layout: Layout,
        record: Record,
        limit: Duration,
        ended: impl FnOnce(Outcome) + Send + 'static,
    ) -> Self {
        let watch = Self::default();
        let link = watch.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + limit;
            loop {
                let verdict = link.link().verdict(Instant::now(), deadline, limit);
                match verdict {
                    Verdict::Wait => std::thread::sleep(LOOK_EVERY),
                    Verdict::Works => return ended(confirm(&layout, &record)),
                    Verdict::GiveUp(problem) => {
                        eprintln!("labtether-agent-rs: the update failed: {problem}");
                        give_up(&layout, &record, &problem);
                        std::process::exit(1);
                    }
                }
            }
        });
        watch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a new agent that connects and stops again a second later counts as working, and the
    /// device is lost to the Hub.
    #[test]
    fn a_new_agent_has_to_stay_connected() {
        let (start, limit) = (Instant::now(), Duration::from_secs(120));
        let deadline = start + limit;
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut link = Link {
            connected_at: Some(at(119)),
            error: None,
        };
        assert_eq!(link.verdict(at(121), deadline, limit), Verdict::Wait);
        assert_eq!(link.verdict(at(129), deadline, limit), Verdict::Works);

        link.connected_at = None;
        link.error = Some("No answer from hub.example.test.".to_owned());
        assert_eq!(link.verdict(at(119), deadline, limit), Verdict::Wait);
        let Verdict::GiveUp(problem) = link.verdict(at(121), deadline, limit) else {
            panic!("a program without a connection stays");
        };
        assert_eq!(
            problem,
            "It did not connect to the Hub within 120 seconds. No answer from hub.example.test."
        );
    }
}
