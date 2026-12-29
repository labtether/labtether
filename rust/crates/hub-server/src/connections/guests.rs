//! Starts, stops and restarts the guests of Proxmox VE and Unraid, and says what came of it.

use std::sync::PoisonError;
use std::time::Duration;

use labtether_client_core::connections::GuestAction;
use labtether_connector_proxmox::{PowerAction, ProxmoxClient, ProxmoxError};
use labtether_connector_storage::UnraidVmAction;
use labtether_hub_db::unix_now;
use tokio::time::{Instant, sleep};

use super::Connections;
use super::access::{Access, Failure};
use super::inventory::{GuestBackend, GuestPlace};
use crate::http_util::{ApiError, finish_or_continue};

/// Proxmox VE itself waits three minutes for a system to shut down.
const LONGEST_TASK: Duration = Duration::from_secs(300);
const BETWEEN_LOOKS: Duration = Duration::from_secs(1);

const fn power(action: GuestAction) -> PowerAction {
    match action {
        GuestAction::Start => PowerAction::Start,
        GuestAction::Restart => PowerAction::Reboot,
        GuestAction::ShutDown => PowerAction::Shutdown,
        GuestAction::Stop => PowerAction::Stop,
    }
}

const fn unraid_power(action: GuestAction) -> UnraidVmAction {
    match action {
        GuestAction::Start => UnraidVmAction::Start,
        GuestAction::Restart => UnraidVmAction::Reboot,
        GuestAction::ShutDown => UnraidVmAction::Stop,
        GuestAction::Stop => UnraidVmAction::ForceStop,
    }
}

const fn verb(action: GuestAction) -> &'static str {
    match action {
        GuestAction::Start => "start",
        GuestAction::Restart => "restart",
        GuestAction::ShutDown => "shut down",
        GuestAction::Stop => "stop",
    }
}

const fn audit_kind(action: GuestAction) -> &'static str {
    match action {
        GuestAction::Start => "guest.start",
        GuestAction::Restart => "guest.restart",
        GuestAction::ShutDown => "guest.shutdown",
        GuestAction::Stop => "guest.stop",
    }
}

impl Connections {
    /// Answers when Proxmox VE has done it. Work that takes longer goes on without the client.
    pub(super) async fn control_guest(
        &self,
        actor: String,
        asset_id: String,
        action: GuestAction,
    ) -> Result<(), ApiError> {
        let inventory = self.collector().inventory();
        let Some((connection_id, guest)) = inventory.guest(&asset_id) else {
            return Err(ApiError::not_found("No connected server has this guest."));
        };
        let blocked = {
            let groups = self.groups().read().unwrap_or_else(PoisonError::into_inner);
            let maintenance = groups.is_in_maintenance(&asset_id, unix_now());
            maintenance.block_power_actions
        };
        if blocked {
            let why = format!(
                "{} is in a group with maintenance, which blocks this.",
                guest.name
            );
            return Err(ApiError::conflict(why));
        }
        let (_, access) = self.access(&connection_id)?;
        let name = guest.name.clone();
        let (this, host) = (self.clone(), guest.host_name.clone());
        let work = finish_or_continue(async move {
            let result = carry_out(&access, &guest, action).await;
            let (outcome, detail) = match &result {
                Ok(()) => ("applied", ""),
                Err(err) => ("failed", err.message()),
            };
            let kind = audit_kind(action);
            this.audit()
                .record_for(&actor, kind, &guest.name, outcome, detail)
                .await;
            let collector = this.collector();
            collector.poll_connection(&connection_id, unix_now()).await;
            result
        });
        work.await?.unwrap_or_else(|| {
            let why = format!(
                "{host} is not done yet. It is still trying to {} {name}.",
                verb(action)
            );
            Err(ApiError::gateway_timeout(why))
        })
    }
}

async fn carry_out(
    access: &Access,
    guest: &GuestPlace,
    action: GuestAction,
) -> Result<(), ApiError> {
    let check = access.check_target().await;
    check.map_err(|problem| ApiError::bad_gateway(problem.why))?;
    match &guest.backend {
        GuestBackend::Proxmox { node, kind, vmid } => {
            let refused = |err: ProxmoxError| {
                let problem = match &err {
                    ProxmoxError::Unauthorized { status: 403, .. } => format!(
                        "This needs the privilege VM.PowerMgmt for {}. The token does not have it.",
                        guest.name
                    ),
                    _ => access.refused(&Failure::from(err)).why,
                };
                ApiError::bad_gateway(problem)
            };
            let client = access.proxmox();
            let client = client.map_err(|problem| ApiError::bad_gateway(problem.why))?;
            let vmid = vmid.to_string();
            let task = client.vm_power(node, *kind, &vmid, power(action)).await;
            let task = task.map_err(refused)?;
            let result = wait_for(&client, node, &task).await.map_err(refused)?;
            match result {
                Some(Ok(())) => Ok(()),
                Some(Err(why)) => Err(ApiError::bad_gateway(format!("{node}: {why}"))),
                None => {
                    let minutes = LONGEST_TASK.as_secs() / 60;
                    let why = format!("{node} did not finish within {minutes} minutes.");
                    Err(ApiError::gateway_timeout(why))
                }
            }
        }
        GuestBackend::Unraid { vm_id } => {
            let client = access
                .unraid()
                .map_err(|problem| ApiError::bad_gateway(problem.why))?;
            client
                .vm_action(vm_id, unraid_power(action))
                .await
                .map_err(|err| ApiError::bad_gateway(access.refused(&Failure::from(err)).why))
        }
    }
}

/// Waits for the end of a task. `None` when it takes too long.
async fn wait_for(
    client: &ProxmoxClient,
    node: &str,
    task: &str,
) -> Result<Option<Result<(), String>>, ProxmoxError> {
    let started = Instant::now();
    while started.elapsed() < LONGEST_TASK {
        let now = client.task_status(node, task).await?;
        if now.succeeded() {
            return Ok(Some(Ok(())));
        }
        if !now.is_running() {
            let why = now.exitstatus.unwrap_or_default();
            let why = why.lines().next().unwrap_or_default().trim();
            let why = if why.is_empty() {
                "The task failed."
            } else {
                why
            };
            return Ok(Some(Err(why.chars().take(200).collect())));
        }
        sleep(BETWEEN_LOOKS).await;
    }
    Ok(None)
}
