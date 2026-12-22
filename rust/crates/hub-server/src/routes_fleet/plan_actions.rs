//! Update plans: look at, approve, run, cancel and delete one.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_client_core::hub_records::UpdateTargetResult;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::access;
use crate::devices::DeviceError;
use crate::http_util::finish_or_continue;

use super::models::UpdatePlanRecord;
use super::pg_sync::persist_update_plan;
use super::runs::{FAILED, RUNNING, SUCCEEDED};
use super::{ApiError, FleetApiState, require_bearer};

const NOT_FOUND: &str = "This update plan no longer exists.";
/// An empty list of packages means every package that has an update.
const UPDATE_ALL: &str = "sysop.packages.update:";
/// Names that clients use for the packages of the operating system.
const PACKAGE_SCOPES: [&str; 4] = ["os", "os_packages", "packages", "system"];

impl FleetApiState {
    fn plan(&self, id: &str) -> Result<UpdatePlanRecord, ApiError> {
        self.read(|data| data.update_plans.iter().find(|p| p.id == id).cloned())
            .ok_or_else(|| ApiError::not_found(NOT_FOUND))
    }

    /// Changes a plan unless `refuse` gives a reason not to.
    fn change_plan(
        &self,
        id: &str,
        refuse: impl FnOnce(&UpdatePlanRecord) -> Option<String>,
        change: impl FnOnce(&mut UpdatePlanRecord),
    ) -> Result<UpdatePlanRecord, ApiError> {
        self.write(|data| {
            let plan = data
                .update_plans
                .iter_mut()
                .find(|plan| plan.id == id)
                .ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
            if let Some(reason) = refuse(plan) {
                return Err(ApiError::conflict(reason));
            }
            change(plan);
            Ok(plan.clone())
        })
    }

    async fn save_plan(&self, plan: &UpdatePlanRecord) -> Result<(), ApiError> {
        match &self.pg {
            Some(pg) => persist_update_plan(pg, plan).await,
            None => Ok(()),
        }
    }
}

/// Why a plan cannot be changed any more.
fn finished_or_running(plan: &UpdatePlanRecord) -> Option<String> {
    match plan.status.as_str() {
        RUNNING => Some("This update plan is running.".to_owned()),
        SUCCEEDED | FAILED => Some("This update plan has already run.".to_owned()),
        "cancelled" => Some("This update plan was cancelled.".to_owned()),
        _ => None,
    }
}

pub(super) async fn get_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    state.plan(&plan_id).map(Json)
}

pub(super) async fn delete_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_bearer(&state, &headers)?;
    let plan = state.plan(&plan_id)?;
    if plan.status == RUNNING {
        return Err(ApiError::conflict("This update plan is running."));
    }
    if let Some(pg) = &state.pg {
        pg.telemetry_ops
            .delete_update_plan(&plan_id)
            .await
            .map_err(|err| ApiError::internal(format!("delete update plan: {err}")))?;
    }
    state.write(|data| data.update_plans.retain(|plan| plan.id != plan_id));
    let audit = &state.audit;
    audit
        .record("update_plan.delete", &plan_id, SUCCEEDED, &plan.name)
        .await;
    Ok(Json(json!({
        "data": { "deleted": true, "plan_id": plan_id }
    })))
}

pub(super) async fn approve_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    set_status(
        &state,
        &headers,
        &plan_id,
        "approved",
        "update_plan.approve",
    )
    .await
}

pub(super) async fn cancel_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    set_status(
        &state,
        &headers,
        &plan_id,
        "cancelled",
        "update_plan.cancel",
    )
    .await
}

async fn set_status(
    state: &FleetApiState,
    headers: &HeaderMap,
    plan_id: &str,
    status: &str,
    audit_action: &str,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    require_bearer(state, headers)?;
    let groups_stay = state.group_changes.lock().await;
    let plan = state.change_plan(plan_id, finished_or_running, |plan| {
        plan.status = status.to_owned();
    })?;
    state.save_plan(&plan).await?;
    drop(groups_stay);
    let audit = &state.audit;
    audit
        .record(audit_action, plan_id, SUCCEEDED, &plan.name)
        .await;
    Ok(Json(plan))
}

/// Sends the update to every device of the plan and records what each one answered.
pub(super) async fn execute_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let groups_stay = state.group_changes.lock().await;
    let plan = state.plan(&plan_id)?;
    let cannot = |scope: &&String| !PACKAGE_SCOPES.contains(&scope.as_str());
    if let Some(scope) = plan.scopes.iter().find(cannot) {
        return Err(ApiError::conflict(format!(
            "LabTether can only update system packages. This plan also asks for {scope}."
        )));
    }
    let targets = plan.targets.iter().map(String::as_str);
    let devices = state.expand_targets(targets).await?;
    state.check_updates_allowed(&devices)?;
    if devices.is_empty() {
        return Err(ApiError::conflict("This update plan has no devices."));
    }
    let before = plan.status;
    let running = state.change_plan(&plan_id, finished_or_running, |plan| {
        plan.status = RUNNING.to_owned();
        plan.results.clear();
    })?;
    state.save_plan(&running).await?;
    drop(groups_stay);
    let actor = access::actor();
    let work = async move { update_devices(&state, &plan_id, devices, &before, &actor).await };
    match finish_or_continue(work).await? {
        Some(result) => result.map(Json),
        None => Ok(Json(running)),
    }
}

async fn update_devices(
    state: &FleetApiState,
    plan_id: &str,
    devices: Vec<String>,
    before: &str,
    actor: &str,
) -> Result<UpdatePlanRecord, ApiError> {
    let mut running = JoinSet::new();
    for asset_id in devices {
        let devices = state.devices.clone();
        running.spawn(async move {
            let answer = devices.run(&asset_id, "install its updates", UPDATE_ALL);
            (answer.await.err(), asset_id)
        });
    }
    let mut results = Vec::new();
    let mut refused: Option<DeviceError> = None;
    let mut anything_sent = false;
    while let Some(Ok((error, asset_id))) = running.join_next().await {
        let status = if error.is_some() { FAILED } else { SUCCEEDED };
        results.push(UpdateTargetResult {
            asset_id,
            status: status.to_owned(),
            error: error.as_ref().map(ToString::to_string),
        });
        match error {
            Some(error) if error.nothing_happened() => refused = Some(error),
            _ => anything_sent = true,
        }
    }
    results.sort_by(|a, b| a.asset_id.cmp(&b.asset_id));
    let failed = results.iter().find_map(|result| result.error.clone());
    let status = if !anything_sent {
        // No device was touched, so the plan can be run again.
        before
    } else if failed.is_some() {
        FAILED
    } else {
        SUCCEEDED
    };
    let count = results.len();
    let groups_stay = state.group_changes.lock().await;
    let plan = state.change_plan(
        plan_id,
        |_| None,
        |plan| {
            plan.status = status.to_owned();
            if anything_sent {
                plan.results = results;
            }
        },
    )?;
    state.save_plan(&plan).await?;
    drop(groups_stay);
    let outcome = if failed.is_some() { FAILED } else { SUCCEEDED };
    let audit = &state.audit;
    audit
        .record_for(
            actor,
            "update_plan.run",
            plan_id,
            outcome,
            &failed.unwrap_or_default(),
        )
        .await;
    match refused {
        Some(_) if !anything_sent && count > 1 => Err(ApiError::conflict(
            "None of these devices is connected and allows updates.",
        )),
        Some(error) if !anything_sent => Err(error.into()),
        _ => Ok(plan),
    }
}
