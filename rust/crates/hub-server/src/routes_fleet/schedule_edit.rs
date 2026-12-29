//! Schedules: list, add, change and delete.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_core::automation::{
    AutomationError, CreateScheduleRequest as LiveScheduleRequest, ScheduleSpec,
};
use labtether_hub_db::unix_now;
use labtether_protocol::cron::CronExpr;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::access;
use crate::edits::{
    Editable, Versioned, changed, changes, finish, not_saved, optional, renamed, required,
};

use super::models::{
    CreateScheduleRequest, MAX_COMMAND_LEN, MAX_CRON_LEN, MAX_LONG_NAME_LEN, MAX_SCHEDULE_TARGETS,
    MAX_TARGET_LEN, ScheduleRecord,
};
use super::ownership::caller_ownership;
use super::runs::SUCCEEDED;
use super::schedules::NOT_FOUND;
use super::validation::normalize_unique_list;
use super::{ApiError, FleetApiState, MAX_REQUEST_BYTES, pg_sync, read_json_body, require_bearer};

impl Editable for ScheduleRecord {
    fn fields(&self) -> Value {
        json!([
            self.name,
            self.cron_expr,
            self.command,
            self.action_id,
            self.targets,
            self.enabled
        ])
    }
}

/// Body of `PATCH /api/v2/schedules/{id}`. A field that is left out stays as it is.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditScheduleRequest {
    #[serde(default)]
    version: String,
    name: Option<String>,
    cron_expr: Option<String>,
    /// Empty for a schedule that runs a saved action.
    command: Option<String>,
    /// Empty for a schedule that runs a command.
    action_id: Option<String>,
    targets: Option<Vec<String>>,
}

/// Adds the next run time, which depends on the clock.
pub(super) fn with_next_run(mut record: ScheduleRecord) -> Versioned<ScheduleRecord> {
    let next = |cron: &str| CronExpr::parse(cron)?.next_run_unix(unix_now());
    record.next_run_unix = next(&record.cron_expr).ok().filter(|_| record.enabled);
    record.into()
}

pub(super) async fn list_schedules(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Versioned<ScheduleRecord>>>, ApiError> {
    require_bearer(&state, &headers)?;
    let mut schedules = state.read(|data| data.schedules.clone());
    if !access::may_look_inside() {
        // It ends with the last line that the command printed.
        schedules.iter_mut().for_each(|it| it.last_error = None);
    }
    Ok(Json(schedules.into_iter().map(with_next_run).collect()))
}

pub(super) async fn create_schedule(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Versioned<ScheduleRecord>>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateScheduleRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let (owner_user_id, created_by_key_id) = caller_ownership();
    let mut record = ScheduleRecord {
        id: String::new(),
        name: read_name(&req.name)?,
        cron_expr: read_cron(&req.cron_expr)?,
        command: read_command(&req.command)?,
        action_id: action_id(req.action_id.as_deref()),
        targets: read_targets(&req.targets)?,
        enabled: req.enabled,
        created_by: access::actor(),
        owner_user_id,
        created_by_key_id,
        created_unix: unix_now(),
        last_run_unix: None,
        next_run_unix: None,
        last_run_status: None,
        last_error: None,
    };
    check_work(&record)?;
    require_scopes(&record)?;
    let saved = finish(async move {
        let _groups_and_actions_stay = state.group_changes.lock().await;
        state.find_schedule_targets(&mut record).await?;
        record.id = state.write(|data| data.next_prefixed_id("sch"));
        state.add_schedule(&record).await?;
        let (actor, audit) = (&record.created_by, &state.audit);
        audit
            .record_for(
                actor,
                "schedule.create",
                &record.id,
                SUCCEEDED,
                &record.name,
            )
            .await;
        Ok(record)
    });
    Ok((StatusCode::CREATED, Json(with_next_run(saved.await?))))
}

pub(super) async fn update_schedule(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Versioned<ScheduleRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: EditScheduleRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let found = state.change_schedule(&id, |_| ());
    let before = found.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
    before.check_version(&req.version, "schedule")?;
    let mut after = before.clone();
    if let Some(name) = req.name {
        after.name = read_name(&name)?;
    }
    if let Some(cron) = req.cron_expr {
        after.cron_expr = read_cron(&cron)?;
    }
    if let Some(command) = req.command {
        after.command = read_command(&command)?;
    }
    if let Some(id) = req.action_id {
        after.action_id = action_id(Some(&id));
    }
    if let Some(targets) = req.targets {
        after.targets = read_targets(&targets)?;
    }
    check_work(&after)?;
    require_scopes(&after)?;
    let actor = access::actor();
    let saved = finish(async move { state.replace_schedule(&before, after, &actor).await });
    Ok(Json(with_next_run(saved.await?)))
}

pub(super) async fn delete_schedule(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    let work = finish(async move {
        let _one_at_a_time = state.group_changes.lock().await;
        let found = state.change_schedule(&id, |_| ());
        let schedule = found.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        if let Some(pg) = &state.pg {
            let deleted = pg.automation.delete_schedule(&id).await;
            deleted.map_err(not_saved)?;
        }
        state.write(|data| data.schedules.retain(|schedule| schedule.id != id));
        if let Some(live) = &state.live_schedules {
            let _ = live.write().await.delete(&id);
        }
        let (audit, name) = (&state.audit, &schedule.name);
        audit
            .record_for(&actor, "schedule.delete", &id, SUCCEEDED, name)
            .await;
        Ok(())
    });
    work.await?;
    Ok(StatusCode::NO_CONTENT)
}

fn read_name(name: &str) -> Result<String, ApiError> {
    required(name, "name", "a name", MAX_LONG_NAME_LEN)
}

fn read_cron(cron: &str) -> Result<String, ApiError> {
    let cron = required(cron, "cron_expr", "a time", MAX_CRON_LEN)?;
    let next = CronExpr::parse(&cron).and_then(|cron| cron.next_run_unix(unix_now()));
    next.map_err(|why| ApiError::bad_request(why.to_string()).at("cron_expr"))?;
    Ok(cron.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn read_command(command: &str) -> Result<String, ApiError> {
    optional(command, "command", MAX_COMMAND_LEN)
}

fn action_id(id: Option<&str>) -> Option<String> {
    let id = id.map(str::trim).filter(|id| !id.is_empty());
    id.map(str::to_owned)
}

fn read_targets(targets: &[String]) -> Result<Vec<String>, ApiError> {
    let (most, longest) = (MAX_SCHEDULE_TARGETS, MAX_TARGET_LEN);
    normalize_unique_list(targets, "targets", most, longest, false)
        .map_err(|why| ApiError::bad_request(why).at("targets"))
}

/// Refuses a schedule that has nothing to run, or nothing to run it on.
fn check_work(record: &ScheduleRecord) -> Result<(), ApiError> {
    if record.action_id.is_some() {
        return Ok(());
    }
    if record.command.is_empty() {
        return Err(ApiError::bad_request("Enter a command.").at("command"));
    }
    if record.targets.is_empty() {
        return Err(ApiError::bad_request("Choose a device or group.").at("targets"));
    }
    Ok(())
}

/// Saving a schedule must not be a way to run what the caller may not run directly.
fn require_scopes(record: &ScheduleRecord) -> Result<(), ApiError> {
    if !record.command.is_empty() {
        access::require("shell:run")?;
    }
    if record.action_id.is_some() {
        access::require("actions:run")?;
    }
    if record.enabled {
        access::require("schedules:run")?;
    }
    Ok(())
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

impl FleetApiState {
    /// Turns the targets into what is saved, and checks the action.
    async fn find_schedule_targets(&self, record: &mut ScheduleRecord) -> Result<(), ApiError> {
        if let Some(id) = &record.action_id
            && !self.read(|data| data.actions.contains_key(id))
        {
            let why = "This action does not exist.";
            return Err(ApiError::bad_request(why).at("action_id"));
        }
        let found = self.saved_targets(record.targets.clone()).await;
        record.targets = found.map_err(|refusal| refusal.at("targets"))?;
        Ok(())
    }

    async fn add_schedule(&self, record: &ScheduleRecord) -> Result<(), ApiError> {
        if let Some(live) = &self.live_schedules {
            let made = live
                .write()
                .await
                .create(live_request(record), record.created_unix);
            made.map_err(|err| match err {
                AutomationError::CapacityExceeded(_) => {
                    ApiError::conflict("The Hub cannot store more schedules.")
                }
                other => ApiError::bad_request(other.to_string()),
            })?;
        }
        if let Some(pg) = &self.pg
            && let Err(err) = pg_sync::persist_schedule(pg, record).await
        {
            if let Some(live) = &self.live_schedules {
                let _ = live.write().await.delete(&record.id);
            }
            return Err(not_saved(err.message()));
        }
        self.write(|data| data.schedules.push(record.clone()));
        Ok(())
    }

    /// Saves `after` in place of `before`, unless the schedule changed in the meantime.
    async fn replace_schedule(
        &self,
        before: &ScheduleRecord,
        mut after: ScheduleRecord,
        actor: &str,
    ) -> Result<ScheduleRecord, ApiError> {
        let _one_at_a_time = self.group_changes.lock().await;
        let id = before.id.as_str();
        let found = self.change_schedule(id, |_| ());
        let now = found.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        now.check_version(&before.version(), "schedule")?;
        self.find_schedule_targets(&mut after).await?;
        if after.version() == now.version() {
            return Ok(now);
        }
        // The result of a run that ended in the meantime stays.
        after.last_run_unix = now.last_run_unix;
        after.last_run_status.clone_from(&now.last_run_status);
        after.last_error.clone_from(&now.last_error);
        if let Some(pg) = &self.pg {
            let saved = pg_sync::persist_schedule(pg, &after).await;
            saved.map_err(|err| not_saved(err.message()))?;
        }
        self.change_schedule(id, |known| known.clone_from(&after));
        if let Some(live) = &self.live_schedules {
            let task = pg_sync::live_schedule(&after);
            let started = live.write().await.import(task, unix_now());
            started.map_err(|err| ApiError::internal(err.to_string()))?;
        }
        let work = |record: &ScheduleRecord| (record.command.clone(), record.action_id.clone());
        let what = changes([
            renamed(&now.name, &after.name),
            changed(&now.cron_expr, &after.cron_expr, "the time"),
            changed(&work(&now), &work(&after), "what it runs"),
            changed(&now.targets, &after.targets, "its devices"),
        ]);
        let (audit, detail) = (&self.audit, format!("{}: {what}", after.name));
        audit
            .record_for(actor, "schedule.update", id, SUCCEEDED, &detail)
            .await;
        Ok(after)
    }
}
