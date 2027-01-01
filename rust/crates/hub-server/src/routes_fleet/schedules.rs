//! Schedules: turn on and off, run now, and the timed runs themselves.

use std::sync::PoisonError;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_client_core::hub_records::ScheduleRun;
use labtether_hub_core::automation::ScheduleClaim;
use labtether_hub_db::unix_now;

use crate::access;
use crate::edits::Versioned;
use crate::http_util::finish_within;

use super::models::{ActionStep, ScheduleRecord};
use super::ownership::caller_ownership;
use super::runs::{FAILED, RUN_ANSWER_WITHIN, RUNNING, SUCCEEDED, StepsDone};
use super::schedule_edit::with_next_run;
use super::{ApiError, FleetApiState, pg_sync, require_bearer};

pub(super) const NOT_FOUND: &str = "This schedule no longer exists.";

pub(super) async fn enable_schedule(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Versioned<ScheduleRecord>>, ApiError> {
    set_enabled(&state, &headers, &id, true).await
}

pub(super) async fn disable_schedule(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Versioned<ScheduleRecord>>, ApiError> {
    set_enabled(&state, &headers, &id, false).await
}

async fn set_enabled(
    state: &FleetApiState,
    headers: &HeaderMap,
    id: &str,
    enabled: bool,
) -> Result<Json<Versioned<ScheduleRecord>>, ApiError> {
    require_bearer(state, headers)?;
    if enabled {
        access::require("schedules:run")?;
    }
    let _groups_stay = state.group_changes.lock().await;
    let new_owner = enabled.then(caller_ownership);
    let record = state
        .change_schedule(id, |record| {
            record.enabled = enabled;
            if let Some((owner_user_id, created_by_key_id)) = new_owner
                && state
                    .creator_revoked(
                        record.owner_user_id.as_deref(),
                        record.created_by_key_id.as_deref(),
                    )
                    .is_some()
            {
                record.owner_user_id = owner_user_id;
                record.created_by_key_id = created_by_key_id;
            }
        })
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

pub(super) async fn run_schedule_now(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    // Read to its end. Otherwise the connection can close in the middle of a long answer.
    _body: Bytes,
) -> Result<Json<ScheduleRun>, ApiError> {
    require_bearer(&state, &headers)?;
    let still_running = ScheduleRun {
        schedule_id: id.clone(),
        status: RUNNING.to_owned(),
        steps: Vec::new(),
    };
    let actor = access::actor();
    let work = async move { state.run_schedule(&id, &actor).await };
    let Some(result) = finish_within(RUN_ANSWER_WITHIN, work).await? else {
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
    pub(super) fn change_schedule(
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
    pub async fn run_due_schedule(&self, claim: ScheduleClaim) {
        let Some(schedule) = self.read(|data| {
            data.schedules
                .iter()
                .find(|item| item.id == claim.schedule_id)
                .cloned()
        }) else {
            return;
        };
        if !schedule.enabled {
            return;
        }
        if let Some(reason) = self.creator_revoked(
            schedule.owner_user_id.as_deref(),
            schedule.created_by_key_id.as_deref(),
        ) {
            self.disable_revoked_schedule(&schedule.id, reason).await;
            return;
        }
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
        let detail = match &result {
            Ok(done) => &done.brief,
            Err(err) => err.message(),
        };
        let audit = &self.audit;
        audit
            .record_for(actor, "schedule.run", id, status, detail)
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
