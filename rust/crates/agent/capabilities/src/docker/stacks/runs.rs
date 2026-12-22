//! What is being done with which stack, and how the last thing ended.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use labtether_protocol::DeviceStackRun;

/// Stacks that are changed at the same time.
const MAX_RUNNING: usize = 4;
/// Stacks whose last run is remembered.
const MAX_KEPT: usize = 200;

#[derive(Clone)]
pub(super) struct LastRun {
    pub(super) record: DeviceStackRun,
    pub(super) output: String,
}

#[derive(Default)]
pub(super) struct Runs(Mutex<BTreeMap<String, LastRun>>);

/// One change that runs. Dropping it without an end counts as a failure.
pub(super) struct Run<'a> {
    runs: &'a Runs,
    name: String,
    before: Option<LastRun>,
    is_open: bool,
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(0))
}

impl Runs {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, LastRun>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn last(&self, name: &str) -> Option<LastRun> {
        self.lock().get(name).cloned()
    }

    pub(super) fn begin(&self, name: &str, action: &str) -> Result<Run<'_>, String> {
        let mut all = self.lock();
        let is_running = |run: &LastRun| run.record.ok.is_none();
        if all.get(name).is_some_and(is_running) {
            return Err(format!("{name} is already being changed."));
        }
        if all.values().filter(|run| is_running(run)).count() >= MAX_RUNNING {
            return Err("Too many stacks are being changed. Wait for one to finish.".to_owned());
        }
        let record = DeviceStackRun {
            action: action.to_owned(),
            started_unix: now(),
            ..DeviceStackRun::default()
        };
        let output = String::new();
        let before = all.insert(name.to_owned(), LastRun { record, output });
        if all.len() > MAX_KEPT {
            let ended = all.iter().filter(|(_, run)| !is_running(run));
            let oldest = ended.min_by_key(|(_, run)| run.record.started_unix);
            if let Some(oldest) = oldest.map(|(name, _)| name.clone()) {
                all.remove(&oldest);
            }
        }
        Ok(Run {
            runs: self,
            name: name.to_owned(),
            before,
            is_open: true,
        })
    }
}

impl Run<'_> {
    /// `is_left`: there is still a stack. How a new one failed is kept without it, because the
    /// Hub may ask for the reason later.
    pub(super) fn finish(mut self, ok: bool, output: &str, is_left: bool) {
        self.is_open = false;
        let mut all = self.runs.lock();
        if ok && !is_left {
            all.remove(&self.name);
        } else if let Some(run) = all.get_mut(&self.name) {
            run.record.ok = Some(ok);
            run.record.finished_unix = Some(now());
            run.output = output.to_owned();
        }
    }

    /// Nothing was done, so the run before stays the last one.
    pub(super) fn cancel(mut self) {
        self.is_open = false;
        let mut all = self.runs.lock();
        match self.before.take() {
            Some(before) => all.insert(self.name.clone(), before),
            None => all.remove(&self.name),
        };
    }
}

impl Drop for Run<'_> {
    fn drop(&mut self) {
        if self.is_open {
            let mut all = self.runs.lock();
            if let Some(run) = all.get_mut(&self.name) {
                run.record.ok = Some(false);
                run.record.finished_unix = Some(now());
            }
        }
    }
}
