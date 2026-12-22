//! Looks for the release of this Hub, and updates the agents that allow it without a person.

use std::time::Duration;

use labtether_client_core::agent_updates::AgentVersion;
use labtether_hub_core::operations::{UpdatePlan, UpdateTargetState};
use labtether_hub_db::unix_now;
use labtether_protocol::AGENT_STAYED_BUSY;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::sleep;

use super::AgentUpdateState;
use super::run::{Starter, stopped_by, version_of};
use crate::routes_ops_control::rollout_store::HUB_RESTARTED;

/// Time for the devices to connect after the Hub started.
const FIRST_LOOK: Duration = Duration::from_secs(2 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// After a try that did not work out.
const TRY_AGAIN: Duration = Duration::from_secs(60 * 60);

/// Whether the device did not get to its update, because it had other work.
fn was_busy(plan: &UpdatePlan, asset_id: &str) -> bool {
    let mut targets = plan.targets.iter();
    targets.any(|it| it.asset_id == asset_id && it.summary.contains(AGENT_STAYED_BUSY))
}

impl AgentUpdateState {
    /// Works until `shutdown` signals `true` or closes.
    pub(crate) fn spawn(&self, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let state = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = async { while shutdown.changed().await.is_ok() && !*shutdown.borrow() {} } => {}
                () = state.look_and_update() => {}
            }
        })
    }

    async fn look_and_update(&self) {
        if !self.releases().can_look() {
            // Neither a key nor a source appears while the Hub runs.
            return;
        }
        while let Err(problem) = self.releases().check().await {
            eprintln!("labtether-hub: no agent release: {problem}");
            sleep(TRY_AGAIN).await;
        }
        sleep(FIRST_LOOK).await;
        loop {
            let wait = match self.update_by_itself().await {
                Ok(()) => LOOK_EVERY,
                Err(problem) => {
                    eprintln!("labtether-hub: agents not updated: {problem}");
                    TRY_AGAIN
                }
            };
            sleep(wait).await;
        }
    }

    /// Starts an update of every device that is due, unless one runs or the last one failed.
    pub(super) async fn update_by_itself(&self) -> Result<(), String> {
        if !self.automatic() {
            return Ok(());
        }
        let text = |err: crate::http_util::ApiError| err.message().to_owned();
        let devices = self.versions().await.map_err(text)?;
        if self.automatic_stopped(&devices).is_some() {
            return Ok(());
        }
        let latest = self.latest_plan();
        let busy = |id: &String| latest.as_ref().is_some_and(|plan| was_busy(plan, id));
        let mut due: Vec<String> = devices
            .iter()
            .filter(|device| self.is_due(device))
            .map(|device| device.asset_id.clone())
            .collect();
        let running = latest.as_ref().is_some_and(super::run::is_running);
        // A device that stays busy must not keep the others from their turn.
        due.sort_by_key(busy);
        let hold = |plan: &UpdatePlan| {
            let ended = plan.completed_unix.unwrap_or_default();
            unix_now() - ended < TRY_AGAIN.as_secs().cast_signed()
        };
        let waits = due.first().is_some_and(busy) && latest.as_ref().is_some_and(hold);
        if due.is_empty() || running || waits {
            return Ok(());
        }
        // Before the update starts, so that a full disk of the Hub does not make a new
        // rollout every minute.
        self.prepare_programs(&due).await.map_err(text)?;
        self.start(&due, Starter::Hub).await.map_err(text)?;
        Ok(())
    }

    fn is_due(&self, device: &AgentVersion) -> bool {
        let details = self.parts().engine.details().get(&device.asset_id);
        // The device remembers this also when the Hub was started again since.
        let failed = details
            .agent_update
            .last
            .is_some_and(|last| !last.ok && last.to == self.releases().version());
        let one = std::slice::from_ref(&device.asset_id);
        device.can_update()
            && !device.only_by_hand
            && !failed
            && self.parts().fleet.check_updates_allowed(one).is_ok()
    }

    /// Why the Hub does not go on by itself: the newest update to this version failed. It goes
    /// on after a person's update that works.
    pub(super) fn automatic_stopped(&self, devices: &[AgentVersion]) -> Option<String> {
        let plan = self.latest_plan()?;
        if version_of(&plan) != self.releases().version() {
            return None;
        }
        if let Some(reason) = stopped_by(&plan) {
            return Some(format!("{reason} It goes on after an update that works."));
        }
        let failed = plan.targets.iter().find(|target| {
            target.state == UpdateTargetState::Failed
                && target.summary != HUB_RESTARTED
                && !was_busy(&plan, &target.asset_id)
        })?;
        let device = devices.iter().find(|d| d.asset_id == failed.asset_id);
        let name = device.map_or(&failed.asset_id, |device| &device.name);
        Some(format!(
            "Stopped, because the update of {name} failed. It goes on after an update that works."
        ))
    }
}
