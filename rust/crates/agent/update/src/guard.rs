//! `previous start-guard`: decides before each start of the service which program it starts.
//!
//! This runs as the earlier program, which is known to work. The new program is not trusted to
//! do any of this, because it may not even start.

use std::path::Path;

use crate::{Layout, Record, disk, record};

/// How often the new program may be started before the earlier one comes back.
pub const MAX_STARTS: u32 = 3;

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
}

/// Runs the guard from the program that is called `previous`.
pub fn run_as_previous() -> Decision {
    let decision = std::env::current_exe()
        .ok()
        .and_then(|exe| run_beside(&exe))
        .unwrap_or(Decision::Nothing);
    match &decision {
        Decision::Nothing => {}
        Decision::StartNew(count) => eprintln!("labtether-agent-rs: update: start {count}"),
        Decision::WentBack(why) => eprintln!("labtether-agent-rs: update undone: {why}"),
        Decision::LeftAlone => eprintln!("labtether-agent-rs: another program was installed"),
    }
    decision
}

fn run_beside(previous: &Path) -> Option<Decision> {
    // The program's name is in the record, and the record's place does not need it.
    let probe = Layout::of_guard(previous, "agent")?;
    let record = Record::read(&probe)?;
    let layout = Layout::of_guard(previous, &record.program)?;
    Some(decide(&layout, record))
}

/// Looks at what is on the disk, not at what an earlier step meant to do, so a power loss
/// between two steps changes nothing.
pub fn decide(layout: &Layout, mut record: Record) -> Decision {
    if !record.is_open() {
        return Decision::Nothing;
    }
    let installed = disk::sha256_of(layout.program()).ok();
    if installed.as_ref() == Some(&record.new_sha256) {
        if let Some(problem) = record.problem.clone() {
            return go_back(layout, record, problem);
        }
        if record.starts >= MAX_STARTS {
            let problem = format!("It stopped {MAX_STARTS} times before it connected to the Hub.");
            return go_back(layout, record, problem);
        }
        return match count_start(layout, &mut record) {
            Ok(count) => Decision::StartNew(count),
            // Without the count a program that always stops would be started for ever.
            Err(err) => {
                let problem = disk::explain(&err, &layout.record());
                go_back(layout, record, problem)
            }
        };
    }
    let is_old = installed.as_ref() == Some(&record.old_sha256);
    if !is_old && installed.is_some() {
        end(layout, record, "Another agent was installed meanwhile.");
        return Decision::LeftAlone;
    }
    if !is_old || record.starts >= MAX_STARTS || record.problem.is_some() {
        // The program is missing, or going back stopped halfway.
        let problem = record.problem.clone();
        let problem = problem.unwrap_or_else(|| "The new agent did not start.".to_owned());
        return go_back(layout, record, problem);
    }
    let new = layout.new_program();
    if disk::sha256_of(&new).ok().as_ref() != Some(&record.new_sha256) {
        let problem = "The downloaded agent is no longer complete.";
        end(layout, record, problem);
        return Decision::WentBack(problem.to_owned());
    }
    // Counted first: a program that is in place was counted.
    let swapped = count_start(layout, &mut record).and_then(|count| {
        disk::swap_program(&new, layout.program(), layout.folder()).map(|()| count)
    });
    match swapped {
        Ok(count) => Decision::StartNew(count),
        Err(err) => {
            let problem = disk::explain(&err, layout.program());
            go_back(layout, record, problem)
        }
    }
}

fn count_start(layout: &Layout, record: &mut Record) -> std::io::Result<u32> {
    record.starts += 1;
    record.write(layout)?;
    Ok(record.starts)
}

/// Puts the earlier program back with one rename. That needs no free space, and at any moment
/// one of the two programs is in place.
fn go_back(layout: &Layout, mut record: Record, problem: String) -> Decision {
    let previous = layout.previous();
    let is_ours = disk::sha256_of(layout.program()).ok().as_ref() == Some(&record.old_sha256);
    if !is_ours {
        if disk::sha256_of(&previous).ok().as_ref() != Some(&record.old_sha256) {
            eprintln!("labtether-agent-rs: the earlier agent is damaged, so it stays aside");
            return Decision::LeftAlone;
        }
        if let Err(err) = disk::swap_program(&previous, layout.program(), layout.folder()) {
            eprintln!(
                "labtether-agent-rs: {}",
                disk::explain(&err, layout.program())
            );
            return Decision::LeftAlone;
        }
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
