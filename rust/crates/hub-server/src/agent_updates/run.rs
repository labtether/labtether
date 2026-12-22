//! One update of several devices, in steps: first one device, then the others in groups. It
//! stops at the first device that does not come back with the new version. A device that is too
//! busy for its update is passed over.

use std::collections::BTreeSet;
use std::time::Duration;

use labtether_client_core::agent_updates::AgentVersion;
use labtether_hub_core::operations::{
    CreateUpdatePlanRequest, RolloutStrategy, UpdatePlan, UpdatePlanner, UpdateTarget,
    UpdateTargetState,
};
use labtether_hub_db::unix_now;
use labtether_protocol::AGENT_STAYED_BUSY;
use labtether_release_trust::{System, plain_version};
use serde_json::Value;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

use super::{AgentUpdateState, result_text};
use crate::access::HUB_TOKEN_NAME;
use crate::devices::DeviceError;
use crate::http_util::{ApiError, listed, random_id};
use crate::routes_ops_control::{AGENT_SCOPE, map_operations_error};

const MAX_DEVICES: usize = 1_000;
const DOING: &str = "update its agent";
/// The agent has 20 minutes for the download, and 30 to finish its work before it restarts.
const ANSWER_LIMIT: Duration = Duration::from_secs(51 * 60);
/// The new agent has two minutes to connect. Then the earlier one starts again and reports.
const BACK_LIMIT: Duration = Duration::from_secs(6 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// After the first device, each step has a fifth of the others.
const STEPS_AFTER_FIRST: usize = 5;
const NAME_START: &str = "Agent ";
/// Begins the reason of a rollout that a person ended.
const STOPPED_BY: &str = "Stopped by ";

pub(super) fn plan_name(version: &str) -> String {
    format!("{NAME_START}{version}")
}

/// The version a rollout installs. Its name is the only place that holds it.
pub(super) fn version_of(plan: &UpdatePlan) -> &str {
    plan.name.strip_prefix(NAME_START).unwrap_or(&plan.name)
}

/// A rollout that stopped can still wait for devices of its last step.
pub(super) fn is_running(plan: &UpdatePlan) -> bool {
    let running = |state| state == UpdateTargetState::Running;
    plan.completed_unix.is_none() || plan.targets.iter().any(|target| running(target.state))
}

/// The reason when a person ended this rollout.
pub(super) fn stopped_by(plan: &UpdatePlan) -> Option<&str> {
    let reason = plan.halt_reason.as_str();
    reason.starts_with(STOPPED_BY).then_some(reason)
}

/// Whether the device did not get to its update, because it had other work.
pub(super) fn was_busy(target: &UpdateTarget) -> bool {
    target.state == UpdateTargetState::Skipped && target.summary.contains(AGENT_STAYED_BUSY)
}

/// Who started an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Starter {
    Person(String),
    Hub,
}

/// The name of the Hub in lists and in the audit log.
pub(super) const HUB_NAME: &str = "Automatic updates";

impl Starter {
    fn name(&self) -> &str {
        match self {
            Self::Person(name) => name,
            Self::Hub => HUB_NAME,
        }
    }
}

impl AgentUpdateState {
    /// Starts updating `wanted` and returns before the first device is done.
    pub(super) async fn start(
        &self,
        wanted: &[String],
        starter: Starter,
    ) -> Result<UpdatePlan, ApiError> {
        if wanted.is_empty() || wanted.len() > MAX_DEVICES {
            return Err(ApiError::bad_request(format!(
                "Choose between 1 and {MAX_DEVICES} devices."
            )));
        }
        let _one = self.0.starting.lock().await;
        if self.latest_plan().is_some_and(|plan| is_running(&plan)) {
            return Err(ApiError::conflict(
                "An update of agents is already running.",
            ));
        }
        let release = self.releases().check().await.map_err(ApiError::conflict)?;
        let version = release.manifest.version().to_owned();
        let devices = self.versions().await?;
        let chosen = choose(wanted, &devices, &version)?;
        self.parts().fleet.check_updates_allowed(&chosen)?;

        let others = chosen.len() - 1;
        let request = CreateUpdatePlanRequest {
            plan_id: random_id("agent-update"),
            name: plan_name(&version),
            strategy: RolloutStrategy::Canary,
            batch_size: others.div_ceil(STEPS_AFTER_FIRST).max(1),
            failure_threshold: 1,
            target_assets: chosen.clone(),
            scopes: vec![AGENT_SCOPE.to_owned()],
            dry_run: false,
            created_by: starter.name().to_owned(),
        };
        let id = request.plan_id.clone();
        let create = |planner: &mut UpdatePlanner| {
            let plan = planner.create_plan(request, unix_now());
            plan.map(|_| ()).map_err(map_operations_error)
        };
        let plan = self.parts().ops.change_rollout(&id, create).await?;
        let names = devices.iter().filter(|d| chosen.contains(&d.asset_id));
        let names: Vec<String> = names.map(|device| device.name.clone()).collect();
        let audit = &self.parts().audit;
        audit
            .record_for(
                starter.name(),
                "agent.update.start",
                &version,
                "started",
                &listed(&names),
            )
            .await;
        let (state, automatic) = (self.clone(), starter == Starter::Hub);
        tokio::spawn(async move {
            if let Err(err) = state.run(&id, &version, automatic, starter.name()).await {
                eprintln!(
                    "labtether-hub: update of the agents stopped: {}",
                    err.message()
                );
                let stop = |planner: &mut UpdatePlanner| {
                    let ended = planner.cancel_plan(&id, err.message(), unix_now());
                    ended.map(|_| ()).map_err(map_operations_error)
                };
                let _ = state.parts().ops.change_rollout(&id, stop).await;
            }
        });
        Ok(plan)
    }

    /// Starts no further device. The ones that update now go on to their end.
    pub(super) async fn stop(&self, person: &str) -> Result<(), ApiError> {
        let plan = self.latest_plan().filter(is_running);
        let plan = plan.ok_or_else(|| ApiError::conflict("No update of agents is running."))?;
        let name = match person {
            HUB_TOKEN_NAME => "the Hub API token",
            person => person,
        };
        let reason = format!("{STOPPED_BY}{name}.");
        let stop = |planner: &mut UpdatePlanner| {
            let stopped = planner.stop_plan(&plan.plan_id, &reason, unix_now());
            stopped.map(|_| ()).map_err(map_operations_error)
        };
        if plan.completed_unix.is_none() {
            self.parts().ops.change_rollout(&plan.plan_id, stop).await?;
            let (audit, version) = (&self.parts().audit, version_of(&plan));
            audit
                .record("agent.update.stop", version, "succeeded", "")
                .await;
        }
        Ok(())
    }

    /// Gets the programs before any device is asked, so that a missing one stops nothing half
    /// done.
    pub(super) async fn prepare_programs(&self, chosen: &[String]) -> Result<(), ApiError> {
        let mut systems = BTreeSet::new();
        for asset_id in chosen {
            if let Some(asset) = self.parts().devices.find(asset_id).await {
                systems.insert(asset.platform);
            }
        }
        for platform in systems {
            let system = System::parse(&platform)
                .ok_or_else(|| ApiError::conflict("There is no agent for one of these systems."))?;
            let ready = self.releases().prepare(system).await;
            ready.map_err(ApiError::conflict)?;
        }
        Ok(())
    }

    async fn run(
        &self,
        id: &str,
        version: &str,
        automatic: bool,
        starter: &str,
    ) -> Result<(), ApiError> {
        let ops = &self.parts().ops;
        let all = self.latest_plan().map(|plan| plan.targets);
        let all = all.into_iter().flatten().map(|target| target.asset_id);
        self.prepare_programs(&all.collect::<Vec<_>>()).await?;
        // Groups begin once the release worked on one device.
        let mut proven = false;
        loop {
            let mut step = {
                let updates = ops.updates().read();
                let updates = updates.unwrap_or_else(std::sync::PoisonError::into_inner);
                updates
                    .next_stage_assets(id)
                    .map_err(map_operations_error)?
            };
            if step.is_empty() {
                return Ok(());
            }
            if !proven {
                step.truncate(1);
            }
            ops.change_rollout(id, |planner| {
                step.iter().try_for_each(|asset_id| {
                    let started = planner.start_target(id, asset_id, unix_now());
                    started.map(|_| ()).map_err(map_operations_error)
                })
            })
            .await?;
            let mut running = JoinSet::new();
            for asset_id in step {
                let (state, version) = (self.clone(), version.to_owned());
                running.spawn(async move {
                    let result = state.update_one(&asset_id, &version, automatic).await;
                    (asset_id, result)
                });
            }
            while let Some(Ok((asset_id, result))) = running.join_next().await {
                let (next, word) = match &result {
                    Ok(_) => {
                        proven = true;
                        (UpdateTargetState::Succeeded, "succeeded")
                    }
                    // Says nothing about the release, so the others get their turn.
                    Err(text) if text.contains(AGENT_STAYED_BUSY) => {
                        (UpdateTargetState::Skipped, "failed")
                    }
                    Err(_) => (UpdateTargetState::Failed, "failed"),
                };
                let text = result.unwrap_or_else(|text| text);
                ops.change_rollout(id, |planner| {
                    let now = unix_now();
                    let kept = planner.record_target_result(id, &asset_id, next, &text, now);
                    kept.map(|_| ()).map_err(map_operations_error)
                })
                .await?;
                let audit = &self.parts().audit;
                audit
                    .record_for(starter, "agent.update", &asset_id, word, &text)
                    .await;
            }
        }
    }

    /// Asks one device to update and waits until it tells how that ended.
    async fn update_one(
        &self,
        asset_id: &str,
        version: &str,
        automatic: bool,
    ) -> Result<String, String> {
        let attempt = random_id("u");
        let end = if automatic { ":auto" } else { "" };
        let command = format!("sysop.agent.update:{version}:{attempt}{end}");
        let devices = &self.parts().devices;
        let name = devices.find(asset_id).await.map(|asset| asset.name);
        let name = name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| asset_id.to_owned());
        let answer = devices.run_within(asset_id, DOING, &command, ANSWER_LIMIT);
        let closed = match answer.await {
            Ok(reply) => closed_text(&reply.output),
            // The update can still go on, for example when the connection broke meanwhile.
            Err(DeviceError::NoAnswer(_)) => String::new(),
            Err(err) => return Err(err.to_string()),
        };
        let mut deadline = Instant::now() + BACK_LIMIT;
        let last_deadline = deadline + ANSWER_LIMIT;
        loop {
            let details = self.parts().engine.details().get(asset_id);
            if details.agent_update.waits.is_some() {
                deadline = (Instant::now() + BACK_LIMIT).min(last_deadline);
            }
            let last = details.agent_update.last;
            if let Some(last) = last.filter(|last| last.attempt == attempt) {
                let runs = details.agent_version.as_deref().map(plain_version);
                let text = result_text(&name, &last);
                return if last.ok && runs == Some(version) {
                    Ok(text + &closed)
                } else if last.ok {
                    Err(format!("{name} did not come back with {version}."))
                } else {
                    Err(text)
                };
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "{name} did not report back after the update to {version}."
                ));
            }
            sleep(LOOK_EVERY).await;
        }
    }
}

/// What the restart of an agent closed, from its answer.
fn closed_text(output: &str) -> String {
    let answer: Option<Value> = serde_json::from_str(output).ok();
    let closed = answer.and_then(|answer| answer.get("closed")?.as_u64());
    match closed {
        None | Some(0) => String::new(),
        Some(1) => ". An open terminal or screen was closed".to_owned(),
        Some(many) => format!(". {many} open terminals and screens were closed"),
    }
}

/// Every device that a person chose has to be able to update now.
fn choose(
    wanted: &[String],
    devices: &[AgentVersion],
    version: &str,
) -> Result<Vec<String>, ApiError> {
    let mut chosen = Vec::with_capacity(wanted.len());
    for asset_id in wanted {
        let device = devices.iter().find(|device| device.asset_id == *asset_id);
        let device = device
            .ok_or_else(|| ApiError::not_found(format!("The Hub has no agent {asset_id}.")))?;
        let name = &device.name;
        let problem = if let Some(refusal) = &device.refusal {
            format!("{name} cannot be updated from here. {refusal}")
        } else if !device.connected {
            format!("{name} is not connected.")
        } else if !device.update_available {
            format!(
                "{name} already has {}, and the release is {version}.",
                device.version
            )
        } else {
            if !chosen.contains(asset_id) {
                chosen.push(asset_id.clone());
            }
            continue;
        };
        return Err(ApiError::conflict(problem));
    }
    Ok(chosen)
}
