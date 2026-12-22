//! Schedules: add, turn on and off, run now, delete, and the timed runs themselves.

use std::sync::PoisonError;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::hub_records::ScheduleRun;
use labtether_hub_core::automation::{
    AutomationError, CreateScheduleRequest as LiveScheduleRequest, ScheduleClaim, ScheduleSpec,
};
use labtether_hub_db::unix_now;

use crate::access;
use crate::http_util::finish_or_continue;

use super::models::{
    ActionStep, CreateScheduleRequest, MAX_COMMAND_LEN, MAX_ID_LEN, MAX_LONG_NAME_LEN,
    MAX_SCHEDULE_TARGETS, MAX_TARGET_LEN, ScheduleRecord,
};
use super::runs::{FAILED, RUNNING, SUCCEEDED, StepsDone};
use super::validation::{
    normalize_unique_list, optional_trimmed, require_trimmed, validate_cron_expr,
};
use super::{ApiError, FleetApiState, MAX_REQUEST_BYTES, pg_sync, read_json_body, require_bearer};

const NOT_FOUND: &str = "This schedule no longer exists.";

/// Adds the next run time, which depends on the clock.
fn with_next_run(mut record: ScheduleRecord) -> ScheduleRecord {
    let spec = ScheduleSpec::Cron(record.cron_expr.clone());
    record.next_run_unix = if record.enabled {
        spec.next_run_unix(unix_now()).ok()
    } else {
        None
    };
    record
}

pub(super) async fn list_schedules(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ScheduleRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let schedules = state.read(|data| data.schedules.clone());
    Ok(Json(schedules.into_iter().map(with_next_run).collect()))
}

pub(super) async fn create_schedule(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ScheduleRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateScheduleRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let name = require_trimmed(&req.name, "schedule name", MAX_LONG_NAME_LEN)
        .map_err(ApiError::bad_request)?;
    let cron_expr = validate_cron_expr(&req.cron_expr).map_err(ApiError::bad_request)?;
    let command = optional_trimmed(&req.command, "command", MAX_COMMAND_LEN)
        .map_err(ApiError::bad_request)?;
    let action_id = match req.action_id {
        Some(raw) => {
            Some(require_trimmed(&raw, "action_id", MAX_ID_LEN).map_err(ApiError::bad_request)?)
        }
        None => None,
    };
    if command.is_empty() && action_id.is_none() {
        return Err(ApiError::bad_request("command or action_id is required"));
    }
    // Saving a schedule must not be a way to run what the caller may not run directly.
    if !command.is_empty() {
        access::require("shell:run")?;
    }
    if action_id.is_some() {
        access::require("actions:run")?;
    }
    if req.enabled {
        access::require("schedules:run")?;
    }
    let targets = normalize_unique_list(
        &req.targets,
        "targets",
        MAX_SCHEDULE_TARGETS,
        MAX_TARGET_LEN,
        false,
    )
    .map_err(ApiError::bad_request)?;
    if action_id.is_none() && targets.is_empty() {
        return Err(ApiError::bad_request(
            "at least one target is required when action_id is omitted",
        ));
    }
    let _groups_and_actions_stay = state.group_changes.lock().await;
    if let Some(id) = &action_id
        && !state.read(|data| data.actions.contains_key(id))
    {
        return Err(ApiError::bad_request("This action does not exist."));
    }
    let targets = state.saved_targets(targets).await?;

    let record = ScheduleRecord {
        id: state.write(|data| data.next_prefixed_id("sch")),
        name,
        cron_expr,
        command,
        action_id,
        targets,
        enabled: req.enabled,
        created_by: access::actor(),
        created_unix: unix_now(),
        last_run_unix: None,
        next_run_unix: None,
        last_run_status: None,
        last_error: None,
    };
    if let Some(live) = &state.live_schedules {
        live.write()
            .await
            .create(live_request(&record), record.created_unix)
            .map_err(|err| match err {
                AutomationError::CapacityExceeded(_) => {
                    ApiError::conflict("The Hub cannot store more schedules.")
                }
                other => ApiError::bad_request(other.to_string()),
            })?;
    }
    if let Some(pg) = &state.pg {
        pg_sync::persist_schedule(pg, &record).await?;
    }
    state.write(|data| data.schedules.push(record.clone()));
    let audit = &state.audit;
    audit
        .record("schedule.create", &record.id, SUCCEEDED, &record.name)
        .await;
    Ok((StatusCode::CREATED, Json(with_next_run(record))))
}

fn live_request(record: &ScheduleRecord) -> LiveScheduleRequest {
    LiveScheduleRequest {
        id: record.id.clone(),
        name: record.name.clone(),
        spec: ScheduleSpec::Cron(record.cron_expr.clone()),
        action_id: record.action_id.clone(),
        command: record.command.clone(),
        targets: record.targets.clone(),
        group_id: None,
        enabled: record.enabled,
        created_by: record.created_by.clone(),
    }
}

pub(super) async fn enable_schedule(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ScheduleRecord>, ApiError> {
    set_enabled(&state, &headers, &id, true).await
}

pub(super) async fn disable_schedule(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ScheduleRecord>, ApiError> {
    set_enabled(&state, &headers, &id, false).await
}

async fn set_enabled(
    state: &FleetApiState,
    headers: &HeaderMap,
    id: &str,
    enabled: bool,
) -> Result<Json<ScheduleRecord>, ApiError> {
    require_bearer(state, headers)?;
    if enabled {
        access::require("schedules:run")?;
    }
    let _groups_stay = state.group_changes.lock().await;
    let record = state
        .change_schedule(id, |record| record.enabled = enabled)
        .ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
    if let Some(live) = &state.live_schedules {
        live.write()
            .await
            .set_enabled(id, enabled, unix_now())
            .map_err(|err| ApiError::internal(err.to_string()))?;
    }
    if let Some(pg) = &state.pg {
        pg_sync::persist_schedule(pg, &record).await?;
    }
    let action = if enabled {
        "schedule.enable"
    } else {
        "schedule.disable"
    };
    let audit = &state.audit;
    audit.record(action, id, SUCCEEDED, &record.name).await;
    Ok(Json(with_next_run(record)))
}

pub(super) async fn delete_schedule(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let name = state.read(|data| {
        let mut schedules = data.schedules.iter();
        let found = schedules.find(|schedule| schedule.id == id);
        found.map(|schedule| schedule.name.clone())
    });
    let name = name.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
    if let Some(pg) = &state.pg {
        pg.automation
            .delete_schedule(&id)
            .await
            .map_err(|err| ApiError::internal(format!("delete schedule: {err}")))?;
    }
    state.write(|data| data.schedules.retain(|schedule| schedule.id != id));
    if let Some(live) = &state.live_schedules {
        // It is already gone when somebody deleted it at the same moment.
        let _ = live.write().await.delete(&id);
    }
    let audit = &state.audit;
    audit.record("schedule.delete", &id, SUCCEEDED, &name).await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn run_schedule_now(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ScheduleRun>, ApiError> {
    require_bearer(&state, &headers)?;
    let still_running = ScheduleRun {
        schedule_id: id.clone(),
        status: RUNNING.to_owned(),
        steps: Vec::new(),
    };
    let actor = access::actor();
    let work = async move { state.run_schedule(&id, &actor).await };
    let Some(result) = finish_or_continue(work).await? else {
        return Ok(Json(still_running));
    };
    result.map(Json)
}

/// Marks a schedule as running for as long as it exists.
struct RunningMark {
    state: FleetApiState,
    id: String,
}

impl RunningMark {
    fn new(state: &FleetApiState, id: &str) -> Option<Self> {
        let mut running = state.running.lock().unwrap_or_else(PoisonError::into_inner);
        running.insert(id.to_owned()).then(|| Self {
            state: state.clone(),
            id: id.to_owned(),
        })
    }
}

impl Drop for RunningMark {
    fn drop(&mut self) {
        let running = self.state.running.lock();
        running
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

impl FleetApiState {
    /// Changes a schedule in memory and returns it as it is now.
    fn change_schedule(
        &self,
        id: &str,
        change: impl FnOnce(&mut ScheduleRecord),
    ) -> Option<ScheduleRecord> {
        self.write(|data| {
            let record = data.schedules.iter_mut().find(|item| item.id == id)?;
            change(record);
            Some(record.clone())
        })
    }

    /// Runs a schedule whose time has come. The result is stored with the schedule.
    pub(crate) async fn run_due_schedule(&self, claim: ScheduleClaim) {
        let actor = format!("schedule {}", claim.schedule_name);
        let _ = self.run_schedule(&claim.schedule_id, &actor).await;
    }

    async fn run_schedule(&self, id: &str, actor: &str) -> Result<ScheduleRun, ApiError> {
        let schedule = self
            .read(|data| data.schedules.iter().find(|item| item.id == id).cloned())
            .ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        let Some(_mark) = RunningMark::new(self, id) else {
            return Err(ApiError::conflict("This schedule is still running."));
        };
        let started = unix_now();
        let result = self.run_schedule_steps(&schedule, actor).await;
        let error = match &result {
            Ok(done) => done.error.as_ref(),
            Err(err) => Some(err),
        };
        let error = error.map(|err| err.message().to_owned());
        let status = if error.is_some() { FAILED } else { SUCCEEDED };
        let groups_stay = self.group_changes.lock().await;
        let changed = self.change_schedule(id, |record| {
            record.last_run_unix = Some(started);
            record.last_run_status = Some(status.to_owned());
            record.last_error.clone_from(&error);
        });
        if let (Some(pg), Some(record)) = (&self.pg, changed)
            && let Err(err) = pg_sync::persist_schedule(pg, &record).await
        {
            eprintln!(
                "labtether-hub: schedule result not saved: {}",
                err.message()
            );
        }
        drop(groups_stay);
        let detail = error.unwrap_or_default();
        let audit = &self.audit;
        audit
            .record_for(actor, "schedule.run", id, status, &detail)
            .await;
        let done = result?;
        match done.error {
            Some(error) if done.nothing_sent => Err(error),
            _ => Ok(ScheduleRun {
                schedule_id: id.to_owned(),
                status: status.to_owned(),
                steps: done.steps,
            }),
        }
    }

    async fn run_schedule_steps(
        &self,
        schedule: &ScheduleRecord,
        actor: &str,
    ) -> Result<StepsDone, ApiError> {
        let steps = match &schedule.action_id {
            Some(action_id) => self.action_steps(action_id).await?,
            None => {
                // A group can get another name while the schedule starts.
                let _groups_stay = self.group_changes.lock().await;
                let now = self
                    .change_schedule(&schedule.id, |_| ())
                    .ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
                let targets = now.targets.iter().map(String::as_str);
                let devices = self.expand_targets(targets).await?;
                let step = |target| ActionStep {
                    name: schedule.name.clone(),
                    target,
                    command: schedule.command.clone(),
                };
                devices.into_iter().map(step).collect()
            }
        };
        let devices: Vec<String> = steps.iter().map(|step| step.target.clone()).collect();
        self.check_maintenance(&devices, |window| window.block_actions)?;
        match &schedule.action_id {
            Some(action_id) => {
                let (_, done) = self.run_saved_action(action_id, steps, actor).await?;
                Ok(done)
            }
            None => Ok(self.run_steps(steps).await),
        }
    }
}
