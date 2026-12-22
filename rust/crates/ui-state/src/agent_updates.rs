//! Agent versions as the pages show them: one device, and all of them in a few lines.

use labtether_client_core::agent_updates::{
    AgentUpdateStep, AgentUpdates, AgentVersion, StepState,
};

use crate::hub_action::{HubAction, Target};

/// Most device names in one line.
const MAX_NAMES: usize = 8;

/// What a page says about the agent of one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentState {
    /// Nothing to do.
    Current,
    Available,
    /// Part of the update that runs now.
    Waiting,
    /// Holds what the device waits for before its agent restarts, or nothing.
    Updating(String),
    /// There is a newer version, and this is why the Hub cannot install it now.
    Blocked(String),
}

/// Devices that share a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentGroup {
    /// A version, or why the Hub does not update these.
    pub label: String,
    pub devices: String,
}

/// The update that runs now or the last one, in a few words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunWords {
    pub summary: String,
    /// What devices wait for before their agent restarts.
    pub notes: Vec<String>,
    /// One line per device that failed, and why the others were not updated.
    pub problems: Vec<String>,
}

pub fn agent_of<'a>(updates: &'a AgentUpdates, asset_id: &str) -> Option<&'a AgentVersion> {
    updates.devices.iter().find(|d| d.asset_id == asset_id)
}

pub fn agent_state(updates: &AgentUpdates, device: &AgentVersion) -> AgentState {
    let run = updates.run.as_ref().filter(|run| run.is_running());
    let step = run.and_then(|run| run.devices.iter().find(|s| s.asset_id == device.asset_id));
    match step.map(|step| (step.state, &step.message)) {
        Some((StepState::Waiting, _)) => return AgentState::Waiting,
        Some((StepState::Updating, waits)) => return AgentState::Updating(waits.clone()),
        _ => {}
    }
    if !device.update_available {
        AgentState::Current
    } else if let Some(refusal) = &device.refusal {
        AgentState::Blocked(refusal.clone())
    } else if !device.connected {
        AgentState::Blocked("This device is not connected.".to_owned())
    } else {
        AgentState::Available
    }
}

/// The action that updates one device, when that can start now.
pub fn update_one(updates: &AgentUpdates, device: &AgentVersion) -> Option<HubAction> {
    let runs = updates.run.as_ref().is_some_and(|run| run.is_running());
    (device.can_update() && !runs).then(|| HubAction::UpdateAgents {
        target: Target::new(device.asset_id.clone(), device.name.clone()),
        asset_ids: vec![device.asset_id.clone()],
    })
}

/// The action that updates every device that can be updated now.
pub fn update_all(updates: &AgentUpdates) -> Option<HubAction> {
    let due: Vec<&AgentVersion> = updates.devices.iter().filter(|d| d.can_update()).collect();
    match due.as_slice() {
        [] => None,
        [only] => update_one(updates, only),
        _ if updates.run.as_ref().is_some_and(|run| run.is_running()) => None,
        many => Some(HubAction::UpdateAgents {
            target: Target::new("agents", format!("{} agents", many.len())),
            asset_ids: many.iter().map(|device| device.asset_id.clone()).collect(),
        }),
    }
}

/// The action that ends the update that runs now, while there are devices it has not reached.
pub fn stop_update(updates: &AgentUpdates) -> Option<HubAction> {
    let run = updates.run.as_ref().filter(|run| run.is_running())?;
    let waiting = |step: &AgentUpdateStep| step.state == StepState::Waiting;
    let target = || Target::new("agent-update", "the agent update");
    (run.devices.iter().any(waiting)).then(|| HubAction::StopAgentUpdate(target()))
}

/// Which devices have which version, the newest first.
pub fn by_version(updates: &AgentUpdates) -> Vec<AgentGroup> {
    let mut groups = grouped(updates.devices.iter().map(|d| (d.version.as_str(), d)));
    let is_current = |label: &str| label == updates.release.version;
    groups.sort_by_key(|group| !is_current(&group.label));
    groups
}

/// Devices that need something else than a button here, by what that is.
pub fn updated_elsewhere(updates: &AgentUpdates) -> Vec<AgentGroup> {
    let refused = updates.devices.iter();
    grouped(refused.filter_map(|d| Some((d.refusal.as_deref()?, d))))
}

fn grouped<'a>(devices: impl Iterator<Item = (&'a str, &'a AgentVersion)>) -> Vec<AgentGroup> {
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    for (label, device) in devices {
        match groups.iter_mut().find(|(known, _)| *known == label) {
            Some((_, names)) => names.push(&device.name),
            None => groups.push((label, vec![&device.name])),
        }
    }
    let group = |(label, names): (&str, Vec<&str>)| AgentGroup {
        label: label.to_owned(),
        devices: names_line(&names),
    };
    groups.into_iter().map(group).collect()
}

fn names_line(names: &[&str]) -> String {
    let shown = names[..names.len().min(MAX_NAMES)].join(", ");
    match names.len().saturating_sub(MAX_NAMES) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// "Updating nas02, 1 of 3 done", or how the last update ended.
pub fn run_words(updates: &AgentUpdates) -> Option<RunWords> {
    let run = updates.run.as_ref()?;
    let names = |state: StepState| -> Vec<&str> {
        let steps = run.devices.iter().filter(|step| step.state == state);
        steps.map(|step| step.name.as_str()).collect()
    };
    let (updated, total) = (names(StepState::Updated).len(), run.devices.len());
    let failed = run.devices.iter().filter(|s| s.state == StepState::Failed);
    let mut problems: Vec<String> = failed.map(|step| step.message.clone()).collect();
    let summary = if run.is_running() {
        match names(StepState::Updating).as_slice() {
            [] => format!("Getting {} ready", run.version),
            now => format!("Updating {}, {updated} of {total} done", names_line(now)),
        }
    } else {
        match run.devices.as_slice() {
            [only] if only.state == StepState::Updated => only.message.clone(),
            [_] => format!("Not updated to {}", run.version),
            _ => format!("{updated} of {total} devices updated to {}", run.version),
        }
    };
    problems.extend(run.problem.clone());
    let skipped = names(StepState::Skipped);
    if !run.is_running() && !skipped.is_empty() && total > 1 {
        problems.push(format!("Not started after that: {}", names_line(&skipped)));
    }
    let waits = run
        .devices
        .iter()
        .filter(|s| s.state == StepState::Updating);
    let waits = waits.map(|step| step.message.clone());
    Some(RunWords {
        summary,
        notes: waits.filter(|text| !text.is_empty()).collect(),
        problems,
    })
}

#[cfg(test)]
mod tests {
    use labtether_client_core::agent_updates::AgentUpdateRun;

    use super::*;

    fn device(name: &str, version: &str, refusal: Option<&str>) -> AgentVersion {
        AgentVersion {
            asset_id: name.to_owned(),
            name: name.to_owned(),
            version: version.to_owned(),
            connected: true,
            update_available: version != "3.0.1",
            refusal: refusal.map(str::to_owned),
            ..AgentVersion::default()
        }
    }

    /// Risk: the page offers an update that cannot start, or hides that a device failed and
    /// that the others still have the old version.
    #[test]
    fn the_page_offers_what_can_start_and_says_what_failed() {
        let mut updates = AgentUpdates {
            devices: vec![
                device("nas01", "3.0.0", None),
                device("nas02", "3.0.0", None),
                device("docker01", "3.0.0", Some("Runs in a container.")),
                device("pve01", "3.0.1", None),
            ],
            ..AgentUpdates::default()
        };
        updates.release.version = "3.0.1".to_owned();
        let Some(HubAction::UpdateAgents { target, asset_ids }) = update_all(&updates) else {
            panic!("two devices can be updated");
        };
        assert_eq!((target.name.as_str(), asset_ids.len()), ("2 agents", 2));
        let blocked = agent_state(&updates, &updates.devices[2]);
        assert_eq!(blocked, AgentState::Blocked("Runs in a container.".into()));
        assert_eq!(by_version(&updates)[0].devices, "pve01");

        let step = |name: &str, state, message: &str| AgentUpdateStep {
            asset_id: name.to_owned(),
            name: name.to_owned(),
            state,
            message: message.to_owned(),
        };
        updates.run = Some(AgentUpdateRun {
            version: "3.0.1".to_owned(),
            devices: vec![
                step("nas01", StepState::Updating, ""),
                step("nas02", StepState::Waiting, ""),
            ],
            ..AgentUpdateRun::default()
        });
        assert_eq!(update_all(&updates), None);
        let words = run_words(&updates).unwrap();
        assert_eq!(words.summary, "Updating nas01, 0 of 2 done");
        assert!(stop_update(&updates).is_some());

        let run = updates.run.as_mut().unwrap();
        run.finished_unix = Some(9);
        run.devices[0] = step("nas01", StepState::Failed, "nas01 still has 3.0.0");
        run.devices[1].state = StepState::Skipped;
        assert_eq!(stop_update(&updates), None);
        let words = run_words(&updates).unwrap();
        assert_eq!(words.summary, "0 of 2 devices updated to 3.0.1");
        let expected = ["nas01 still has 3.0.0", "Not started after that: nas02"];
        assert_eq!(words.problems, expected);

        updates.run.as_mut().unwrap().devices.truncate(1);
        let words = run_words(&updates).unwrap();
        assert_eq!(words.summary, "Not updated to 3.0.1");
        assert_eq!(words.problems, ["nas01 still has 3.0.0"]);
    }
}
