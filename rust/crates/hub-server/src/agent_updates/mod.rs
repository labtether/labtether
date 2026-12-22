//! Updates of the agents: which version each device has, the signed release that belongs to this
//! Hub, and rollouts that stop when a device does not come back with the new version.
//!
//! The Hub only offers a release. Each device decides with its own settings and with the keys in
//! its own program, so nothing here can make it run something else.

mod automatic;
mod release;
mod routes;
mod run;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::sync::Arc;

use labtether_client_core::agent_updates::{
    AgentUpdateResult, AgentUpdateRun, AgentUpdateStep, AgentUpdates, AgentVersion, StepState,
};
use labtether_hub_core::agent_update_report::{UpdateOutcome, UpdateStanding, UpdateWaits};
use labtether_hub_core::operations::{
    UpdatePlan, UpdatePlanStatus, UpdateTarget, UpdateTargetState,
};
use labtether_hub_core::{HubEngine, TokenRegistry};
use labtether_hub_db::StoredAsset;
use labtether_release_trust::{TrustError, TrustedKeys, is_newer, plain_version};
use tokio::sync::{Mutex, Semaphore};

pub use release::ReleaseSource;
use release::ReleaseStore;
pub use routes::agent_updates_router;

use crate::agent_access::AgentAccess;
use crate::audit_log::AuditLog;
use crate::devices::Devices;
use crate::http_util::ApiError;
use crate::routes_fleet::FleetApiState;
use crate::routes_ops_control::rollout_store::HUB_RESTARTED;
use crate::routes_ops_control::{OpsControlState, is_for_agents};

/// Devices that download at the same time.
const DOWNLOADS_AT_ONCE: usize = 8;
/// For an agent from before updates existed.
const TOO_OLD: &str = "Run the installer once on this device to allow updates.";

/// The other parts of the Hub that updates need.
pub struct Parts {
    pub api_tokens: Arc<TokenRegistry>,
    pub access: AgentAccess,
    pub devices: Devices,
    pub engine: Arc<HubEngine>,
    pub audit: AuditLog,
    /// Knows the maintenance windows that block updates.
    pub fleet: FleetApiState,
    /// Holds the rollouts and the settings.
    pub ops: OpsControlState,
}

struct Inner {
    parts: Parts,
    releases: ReleaseStore,
    downloads: Arc<Semaphore>,
    /// Held while the devices for a new update are chosen, so that two never run at once.
    starting: Mutex<()>,
}

#[derive(Clone)]
pub struct AgentUpdateState(Arc<Inner>);

impl AgentUpdateState {
    pub fn new(parts: Parts) -> Self {
        Self::with_keys(parts, crate::VERSION, TrustedKeys::built_in())
    }

    fn with_keys(parts: Parts, version: &str, keys: Result<TrustedKeys, TrustError>) -> Self {
        Self(Arc::new(Inner {
            parts,
            releases: ReleaseStore::new(version, keys),
            downloads: Arc::new(Semaphore::new(DOWNLOADS_AT_ONCE)),
            starting: Mutex::default(),
        }))
    }

    /// Tells the Hub where releases come from. Without this it never looks for one.
    pub fn set_source(&self, source: ReleaseSource) {
        self.0.releases.set_source(source);
    }

    fn parts(&self) -> &Parts {
        &self.0.parts
    }

    fn releases(&self) -> &ReleaseStore {
        &self.0.releases
    }

    fn automatic(&self) -> bool {
        let settings = self.parts().ops.settings().read();
        settings
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .automatic_agent_updates()
    }

    /// Everything about agent versions, for `GET /api/v2/updates/agent`.
    async fn overview(&self) -> Result<AgentUpdates, ApiError> {
        let devices = self.versions().await?;
        let plan = self.latest_plan();
        let automatic = self.automatic();
        let stopped = automatic.then(|| self.automatic_stopped(&devices));
        Ok(AgentUpdates {
            hub_version: plain_version(crate::VERSION).to_owned(),
            release: self.releases().describe(),
            automatic,
            automatic_stopped: stopped.flatten(),
            run: plan.map(|plan| {
                let details = self.parts().engine.details();
                run_record(&plan, &devices, |id| details.get(id).agent_update.waits)
            }),
            devices,
        })
    }

    /// Every device whose agent the Hub heard since it started, by name.
    async fn versions(&self) -> Result<Vec<AgentVersion>, ApiError> {
        let assets = self.parts().devices.list().await;
        let assets =
            assets.map_err(|_| ApiError::internal("The Hub could not read its database."))?;
        let release = self.releases().ready();
        let offered = release.as_ref().map(|release| release.manifest.version());
        let connected = self.parts().devices.connected();
        let mut devices: Vec<AgentVersion> = assets
            .into_iter()
            .filter_map(|asset| self.version_of(asset, offered, &connected))
            .collect();
        devices.sort_by(|a, b| (&a.name, &a.asset_id).cmp(&(&b.name, &b.asset_id)));
        Ok(devices)
    }

    fn version_of(
        &self,
        asset: StoredAsset,
        offered: Option<&str>,
        connected: &HashSet<String>,
    ) -> Option<AgentVersion> {
        let details = self.parts().engine.details().get(&asset.asset_id);
        let version = plain_version(&details.agent_version?).to_owned();
        let report = details.agent_update;
        let name = if asset.name.trim().is_empty() {
            asset.asset_id.clone()
        } else {
            asset.name
        };
        let refusal = match report.standing {
            Some(standing) => standing.refusal(),
            None => Some(TOO_OLD),
        };
        Some(AgentVersion {
            connected: connected.contains(&asset.asset_id),
            update_available: offered.is_some_and(|offered| is_newer(offered, &version)),
            refusal: refusal.map(str::to_owned),
            only_by_hand: report.standing == Some(UpdateStanding::ByHand),
            last: report.last.map(|last| AgentUpdateResult {
                ok: last.ok,
                message: result_text(&name, &last),
                at_unix: last.at_unix,
            }),
            asset_id: asset.asset_id,
            name,
            version,
        })
    }

    /// The rollout of agents that runs now, else the newest one.
    fn latest_plan(&self) -> Option<UpdatePlan> {
        let updates = self.parts().ops.updates().read();
        let updates = updates.unwrap_or_else(std::sync::PoisonError::into_inner);
        let plans = updates.list_plans().into_iter();
        plans
            .filter(|plan| is_for_agents(plan))
            .max_by_key(|plan| (run::is_running(plan), plan.created_unix))
            .cloned()
    }
}

/// How an update ended, as a sentence about the device.
fn result_text(name: &str, last: &UpdateOutcome) -> String {
    if last.ok {
        format!("{name} updated to {}", last.to)
    } else if last.message.is_empty() {
        format!("{name} still has {}", last.from)
    } else {
        format!("{name} still has {}: {}", last.from, last.message)
    }
}

/// What a device does before it restarts for its update.
fn waits_text(name: &str, waits: UpdateWaits) -> String {
    match waits {
        UpdateWaits::Work => format!("{name} finishes its work first."),
        UpdateWaits::Sessions => {
            format!("Open terminals and screens of {name} close within 5 minutes.")
        }
    }
}

fn run_record(
    plan: &UpdatePlan,
    devices: &[AgentVersion],
    waits: impl Fn(&str) -> Option<UpdateWaits>,
) -> AgentUpdateRun {
    let version = run::version_of(plan);
    let device_of = |target: &UpdateTarget| devices.iter().find(|d| d.asset_id == target.asset_id);
    // The device goes on alone while the Hub restarts.
    let went_on = |target: &UpdateTarget| {
        let has_it = device_of(target).is_some_and(|device| device.version == version);
        target.state == UpdateTargetState::Failed && target.summary == HUB_RESTARTED && has_it
    };
    let step = |target: &UpdateTarget| {
        let device = device_of(target);
        let name = device.map_or(&target.asset_id, |device| &device.name);
        let (state, message) = match target.state {
            UpdateTargetState::Pending => (StepState::Waiting, String::new()),
            UpdateTargetState::Running => {
                let waits = waits(&target.asset_id).map(|waits| waits_text(name, waits));
                (StepState::Updating, waits.unwrap_or_default())
            }
            UpdateTargetState::Succeeded => (StepState::Updated, target.summary.clone()),
            UpdateTargetState::Failed if went_on(target) => {
                (StepState::Updated, format!("{name} updated to {version}"))
            }
            UpdateTargetState::Failed => (StepState::Failed, target.summary.clone()),
            UpdateTargetState::Skipped if run::was_busy(target) => {
                (StepState::Failed, target.summary.clone())
            }
            UpdateTargetState::Skipped => (
                StepState::Skipped,
                format!("{name} was not updated, because the update stopped before it."),
            ),
        };
        AgentUpdateStep {
            asset_id: target.asset_id.clone(),
            name: name.clone(),
            state,
            message,
        }
    };
    let any = |state: UpdateTargetState| plan.targets.iter().any(|target| target.state == state);
    let problem = if plan.targets.iter().any(went_on) {
        any(UpdateTargetState::Skipped).then(|| HUB_RESTARTED.to_owned())
    } else {
        let stopped = plan.status == UpdatePlanStatus::Halted && !any(UpdateTargetState::Failed);
        stopped.then(|| plan.halt_reason.clone())
    };
    AgentUpdateRun {
        problem,
        plan_id: plan.plan_id.clone(),
        version: version.to_owned(),
        started_by: plan.created_by.clone(),
        started_unix: plan.created_unix,
        finished_unix: plan.completed_unix.filter(|_| !run::is_running(plan)),
        devices: plan.targets.iter().map(step).collect(),
    }
}
