//! `previous start-guard`: decides before each start of the service which program it starts.
//!
//! This runs as the earlier program, which is known to work. The new program is not trusted to
//! do any of this, because it may not even start.

use std::path::Path;

use crate::swap::{Installed, Swap};
use crate::{Layout, Record, disk, record};

/// How often the new program may be started before the earlier one comes back.
pub const MAX_STARTS: u32 = 3;

/// The name that the installers give the agent.
const PROGRAM: &str = if cfg!(windows) {
    "labtether-agent-rs.exe"
} else {
    "labtether-agent-rs"
};

/// What the guard did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// No update is open.
    Nothing,
    /// The new program starts now, for the given time.
    StartNew(u32),
    /// The earlier program is back in its place.
    WentBack(String),
    /// Somebody installed another program meanwhile. The update is over.
    LeftAlone,
    /// The earlier program could not be put back. The next start tries it again.
    Stuck(String),
}

/// Runs the guard from the program that is called `previous`.
pub fn run_as_previous() -> Decision {
    std::env::current_exe()
        .ok()
        .and_then(|exe| layout_beside(&exe))
        .map_or(Decision::Nothing, |layout| run(&layout))
}

/// Decides which program starts now.
pub fn run(layout: &Layout) -> Decision {
    let decision = Record::read(layout).map_or(Decision::Nothing, |record| decide(layout, record));
    match &decision {
        Decision::Nothing => {}
        Decision::StartNew(count) => eprintln!("labtether-agent-rs: update: start {count}"),
        Decision::WentBack(why) => eprintln!("labtether-agent-rs: update undone: {why}"),
        Decision::LeftAlone => eprintln!("labtether-agent-rs: another program was installed"),
        Decision::Stuck(why) => eprintln!("labtether-agent-rs: cannot undo the update: {why}"),
    }
    decision
}

/// The layout of the agent that `previous` guards. `None` when it is not such a program.
pub fn layout_beside(previous: &Path) -> Option<Layout> {
    // The program's name is in the record, and the record's place does not need it.
    let probe = Layout::of_guard(previous, PROGRAM)?;
    match Record::read(&probe) {
        Some(record) => Layout::of_guard(previous, &record.program),
        None => Some(probe),
    }
}

/// Looks at what is on the disk, not at what an earlier step meant to do, so a power loss
/// between two steps changes nothing.
pub fn decide(layout: &Layout, mut record: Record) -> Decision {
    if !record.is_open() {
        return Decision::Nothing;
    }
    let agent = Swap::agent(layout, &record);
    let helper = Swap::helper(layout, &record);
    let installed = agent.installed();
    if installed == Installed::Other {
        end(layout, record, "Another agent was installed meanwhile.");
        return Decision::LeftAlone;
    }
    if let Some(problem) = problem(&record, installed, &agent, helper.as_ref()) {
        return go_back(layout, record, problem);
    }
    // Counted first: a program that is in place was counted. Without the count a program that
    // always stops would be started for ever.
    record.starts += 1;
    if let Err(err) = record.write(layout) {
        let problem = disk::explain(&err, &layout.record());
        return go_back(layout, record, problem);
    }
    // The agent last: when it is in place, its helper is, too.
    let helper = helper.as_ref().map_or(Ok(()), Swap::bring_in);
    match helper.and_then(|()| agent.bring_in()) {
        Ok(()) => Decision::StartNew(record.starts),
        Err(problem) => go_back(layout, record, problem),
    }
}

/// Why the new agent does not start again.
fn problem(
    record: &Record,
    installed: Installed,
    agent: &Swap,
    helper: Option<&Swap>,
) -> Option<String> {
    if record.problem.is_some() {
        return record.problem.clone();
    }
    let is_spent = record.starts >= MAX_STARTS;
    if is_spent && installed == Installed::New {
        Some(format!(
            "It stopped {MAX_STARTS} times before it connected to the Hub."
        ))
    } else if is_spent || installed == Installed::Missing {
        Some("The new agent did not start.".to_owned())
    } else if !agent.is_complete() || !helper.is_none_or(Swap::is_complete) {
        Some("The downloaded program is no longer complete.".to_owned())
    } else {
        None
    }
}

/// Puts the earlier programs back. At the end that is one rename for each, which needs no free
/// space. The agent goes last: after that the guard does not run any more.
fn go_back(layout: &Layout, mut record: Record, problem: String) -> Decision {
    let agent = Swap::agent(layout, &record);
    let helper = Swap::helper(layout, &record);
    let helper = |step: fn(&Swap) -> Result<(), String>| helper.as_ref().map_or(Ok(()), step);
    if let Err(why) = agent
        .prepare_back()
        .and_then(|()| helper(Swap::prepare_back))
        .and_then(|()| helper(Swap::put_back))
        .and_then(|()| agent.put_back())
    {
        return Decision::Stuck(why);
    }
    // The earlier program finishes the record when this cannot be written.
    record.problem = Some(problem.clone());
    let _ = record.write(layout);
    Decision::WentBack(problem)
}

fn end(layout: &Layout, mut record: Record, problem: &str) {
    record.end(Some(problem.to_owned()));
    if record.write(layout).is_ok() {
        record::clean(layout);
    }
}
