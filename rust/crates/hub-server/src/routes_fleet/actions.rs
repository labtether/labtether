//! Saved actions: list, add, change and delete.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_db::unix_now;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::access;
use crate::edits::{
    Editable, Versioned, changed, changes, finish, not_saved, optional, renamed, required,
};
use crate::http_util::listed;

use super::models::{
    ActionStep, CreateSavedActionRequest, MAX_COMMAND_LEN, MAX_DESC_LEN, MAX_LONG_NAME_LEN,
    MAX_STEPS, MAX_TARGET_LEN, SavedActionRecord,
};
use super::{ApiError, FleetApiState, MAX_REQUEST_BYTES, pg_sync, read_json_body, require_bearer};

const NOT_FOUND: &str = "This action no longer exists.";

impl Editable for SavedActionRecord {
    fn fields(&self) -> Value {
        json!([self.name, self.description, self.steps])
    }
}

/// Body of `PATCH /api/v2/actions/{id}`. A field that is left out stays as it is.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditActionRequest {
    #[serde(default)]
    version: String,
    name: Option<String>,
    description: Option<String>,
    steps: Option<Vec<ActionStep>>,
}

pub(super) async fn list_actions(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Versioned<SavedActionRecord>>>, ApiError> {
    require_bearer(&state, &headers)?;
    let mut actions = state.read(|data| data.actions.values().cloned().collect::<Vec<_>>());
    if !access::may_look_inside() {
        // It ends with the last line that the command printed.
        actions.iter_mut().for_each(|it| it.last_run_error = None);
    }
    Ok(Json(actions.into_iter().map(Versioned::from).collect()))
}

pub(super) async fn create_action(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Versioned<SavedActionRecord>>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateSavedActionRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let mut record = SavedActionRecord {
        id: String::new(),
        name: read_name(&req.name)?,
        description: optional(&req.description, "description", MAX_DESC_LEN)?,
        steps: read_steps(req.steps)?,
        step_count: 0,
        targets: Vec::new(),
        created_by: access::actor(),
        created_unix: unix_now(),
        last_run_id: None,
        last_run_unix: None,
        last_run_status: None,
        last_run_error: None,
    };
    access::require("shell:run")?;
    let saved = finish(async move {
        let _groups_stay = state.group_changes.lock().await;
        state.find_step_targets(&mut record).await?;
        record.id = state.write(|data| data.next_prefixed_id("act"));
        if let Some(pg) = &state.pg {
            let saved = pg_sync::persist_action(pg, &record).await;
            saved.map_err(|err| not_saved(err.message()))?;
        }
        state.write(|data| data.actions.insert(record.id.clone(), record.clone()));
        let (actor, audit) = (&record.created_by, &state.audit);
        audit
            .record_for(
                actor,
                "action.create",
                &record.id,
                "succeeded",
                &record.name,
            )
            .await;
        Ok(record)
    });
    Ok((StatusCode::CREATED, Json(saved.await?.into())))
}

pub(super) async fn update_action(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Versioned<SavedActionRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: EditActionRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    // Changing a saved action must not be a way to run what the caller may not run directly.
    access::require("shell:run")?;
    let actor = access::actor();
    let saved = finish(async move { state.edit_action(&id, req, &actor).await });
    Ok(Json(saved.await?.into()))
}

/// Deletes a saved action. A run that has started goes on, and the audit log keeps its runs.
pub(super) async fn delete_action(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    finish(async move { state.remove_action(&id, &actor).await }).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn read_name(name: &str) -> Result<String, ApiError> {
    required(name, "name", "a name", MAX_LONG_NAME_LEN)
}

/// Checks the steps. A step without a name is called like its command.
fn read_steps(steps: Vec<ActionStep>) -> Result<Vec<ActionStep>, ApiError> {
    if steps.is_empty() {
        return Err(ApiError::bad_request("Add at least one step.").at("steps"));
    }
    if steps.len() > MAX_STEPS {
        let why = format!("An action has at most {MAX_STEPS} steps.");
        return Err(ApiError::bad_request(why).at("steps"));
    }
    let read = |step: ActionStep| {
        let command = required(&step.command, "steps", "a command", MAX_COMMAND_LEN)?;
        let mut name = optional(&step.name, "steps", MAX_LONG_NAME_LEN)?;
        if name.is_empty() {
            let first = command.lines().next().unwrap_or_default();
            name = first.chars().take(MAX_LONG_NAME_LEN).collect();
        }
        Ok(ActionStep {
            name,
            target: required(&step.target, "steps", "a device or group", MAX_TARGET_LEN)?,
            command,
        })
    };
    steps.into_iter().map(read).collect()
}

impl FleetApiState {
    /// Turns the targets of the steps into what is saved, and fills in what follows from them.
    async fn find_step_targets(&self, record: &mut SavedActionRecord) -> Result<(), ApiError> {
        let targets = record.steps.iter().map(|step| step.target.clone());
        let found = self.saved_targets(targets.collect()).await;
        let found = found.map_err(|refusal| refusal.at("steps"))?;
        record.targets.clear();
        for (step, target) in record.steps.iter_mut().zip(found) {
            if !record.targets.contains(&target) {
                record.targets.push(target.clone());
            }
            step.target = target;
        }
        record.step_count = u32::try_from(record.steps.len()).unwrap_or(u32::MAX);
        Ok(())
    }

    async fn edit_action(
        &self,
        id: &str,
        req: EditActionRequest,
        actor: &str,
    ) -> Result<SavedActionRecord, ApiError> {
        let _one_at_a_time = self.group_changes.lock().await;
        let known = self.read(|data| data.actions.get(id).cloned());
        let before = known.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        before.check_version(&req.version, "action")?;
        let mut after = before.clone();
        if let Some(name) = req.name {
            after.name = read_name(&name)?;
        }
        if let Some(description) = req.description {
            after.description = optional(&description, "description", MAX_DESC_LEN)?;
        }
        if let Some(steps) = req.steps {
            after.steps = read_steps(steps)?;
            self.find_step_targets(&mut after).await?;
        }
        if after == before {
            return Ok(before);
        }
        if let Some(pg) = &self.pg {
            let saved = pg_sync::persist_action(pg, &after).await;
            saved.map_err(|err| not_saved(err.message()))?;
        }
        // A run can end at the same moment, so its result stays as it is.
        let after = self.write(|data| {
            let known = data.actions.get_mut(id)?;
            known.name.clone_from(&after.name);
            known.description.clone_from(&after.description);
            known.steps.clone_from(&after.steps);
            known.step_count = after.step_count;
            known.targets.clone_from(&after.targets);
            Some(known.clone())
        });
        let after = after.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        let what = changes([
            renamed(&before.name, &after.name),
            changed(&before.description, &after.description, "the description"),
            changed(&before.steps, &after.steps, "the steps"),
        ]);
        let audit = &self.audit;
        let detail = format!("{}: {what}", after.name);
        audit
            .record_for(actor, "action.update", id, "succeeded", &detail)
            .await;
        Ok(after)
    }

    async fn remove_action(&self, id: &str, actor: &str) -> Result<(), ApiError> {
        // No schedule can be saved for this action meanwhile.
        let _one_at_a_time = self.group_changes.lock().await;
        let (name, users) = self.read(|data| {
            let schedules = data.schedules.iter();
            let users = schedules.filter(|item| item.action_id.as_deref() == Some(id));
            let users: Vec<String> = users.map(|s| format!("schedule {}", s.name)).collect();
            (data.actions.get(id).map(|a| a.name.clone()), users)
        });
        let name = name.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        if !users.is_empty() {
            return Err(ApiError::conflict(format!(
                "{name} is still used by {}. Delete those first.",
                listed(&users)
            ))
            .with_code("action_in_use"));
        }
        if let Some(pg) = &self.pg {
            let deleted = pg.automation.delete_saved_action(id).await;
            deleted.map_err(not_saved)?;
        }
        self.write(|data| data.actions.remove(id));
        let audit = &self.audit;
        audit
            .record_for(actor, "action.delete", id, "succeeded", &name)
            .await;
        Ok(())
    }
}
