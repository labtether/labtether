//! Groups: change and delete one, together with what is saved for it.
//!
//! Schedules, actions and update plans can name a group. A new name goes into them too, so
//! that a device which takes the old name later does not get their commands.

use std::sync::PoisonError;

use aws_lc_rs::digest::{SHA256, digest};
use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use data_encoding::HEXLOWER;
use labtether_hub_db::pg_groups::PgGroupEdit;
use labtether_hub_db::unix_now;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::access;

use super::handlers_infra::slugify_ascii;
use super::models::{
    ActionStep, GroupRecord, MAX_DESC_LEN, MAX_GROUP_ASSETS, MAX_ID_LEN, MAX_NAME_LEN,
};
use super::pg_sync::group_row;
use super::validation::{normalize_unique_list, optional_trimmed, require_trimmed};
use super::{
    ApiError, FleetApiState, FleetData, MAX_REQUEST_BYTES, read_json_body, require_bearer,
};

const NOT_FOUND: &str = "This group no longer exists.";
/// Most names in one sentence.
const MAX_LISTED: usize = 10;

/// A group with the version that a change of it must name.
#[derive(Debug, Clone, Serialize)]
pub(super) struct GroupAnswer {
    #[serde(flatten)]
    group: GroupRecord,
    version: String,
}

impl From<GroupRecord> for GroupAnswer {
    fn from(group: GroupRecord) -> Self {
        let version = version(&group);
        Self { group, version }
    }
}

/// Stands for the fields that can be changed, so it is the same after a restart.
fn version(group: &GroupRecord) -> String {
    let mut members: Vec<&String> = group.asset_ids.iter().collect();
    members.sort();
    let fields = json!([group.name, group.description, members]).to_string();
    let hash = digest(&SHA256, fields.as_bytes());
    HEXLOWER.encode(&hash.as_ref()[..8])
}

/// Body of `PATCH /api/v2/groups/{id}`. A field that is left out stays as it is.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditGroupRequest {
    /// The `version` of the group that the person saw.
    #[serde(default)]
    version: String,
    name: Option<String>,
    description: Option<String>,
    asset_ids: Option<Vec<String>>,
}

pub(super) async fn update_group(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<GroupAnswer>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: EditGroupRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let actor = access::actor();
    // The database and the memory must not differ when the client goes away halfway.
    let work = tokio::spawn(async move { state.edit_group(&id, req, &actor).await });
    let group = work.await.map_err(|_| not_saved("task stopped"))??;
    Ok(Json(group.into()))
}

pub(super) async fn delete_group(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    let work = tokio::spawn(async move { state.remove_group(&id, &actor).await });
    work.await.map_err(|_| not_saved("task stopped"))??;
    Ok(StatusCode::NO_CONTENT)
}

fn not_saved(err: impl std::fmt::Display) -> ApiError {
    eprintln!("labtether-hub: group not saved: {err}");
    ApiError::internal("The Hub could not save this. Try again.")
}

fn listed(names: &[String]) -> String {
    let shown = names[..names.len().min(MAX_LISTED)].join(", ");
    match names.len().saturating_sub(MAX_LISTED) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Whether a saved target means `group`.
fn means(target: &str, group: &GroupRecord) -> bool {
    let target = target.trim();
    target == group.id || target.eq_ignore_ascii_case(&group.name)
}

fn can_still_run(plan_status: &str) -> bool {
    !matches!(plan_status, "succeeded" | "failed" | "cancelled")
}

/// Saved targets with the new name of a group, by the id of what they belong to.
#[derive(Default)]
struct Renamed {
    schedules: Vec<(String, Vec<String>)>,
    actions: Vec<(String, Vec<ActionStep>)>,
    plans: Vec<(String, Vec<String>)>,
}

impl Renamed {
    fn find(data: &FleetData, group: &GroupRecord, name: &str) -> Self {
        // A target that uses the id stays as it is.
        let new = |target: &String| {
            let by_name = target != &group.id && means(target, group);
            if by_name {
                name.to_owned()
            } else {
                target.clone()
            }
        };
        let targets = |id: &String, old: &[String]| {
            let changed: Vec<String> = old.iter().map(new).collect();
            (changed != old).then(|| (id.clone(), changed))
        };
        let schedules = data.schedules.iter();
        let plans = data.update_plans.iter();
        let actions = data.actions.values().filter_map(|action| {
            let mut steps = action.steps.clone();
            for step in &mut steps {
                step.target = new(&step.target);
            }
            (steps != action.steps).then(|| (action.id.clone(), steps))
        });
        Self {
            schedules: schedules
                .filter_map(|item| targets(&item.id, &item.targets))
                .collect(),
            actions: actions.collect(),
            plans: plans
                .filter(|plan| can_still_run(&plan.status))
                .filter_map(|plan| targets(&plan.id, &plan.targets))
                .collect(),
        }
    }

    fn apply(self, data: &mut FleetData) {
        for (id, targets) in self.schedules {
            if let Some(item) = data.schedules.iter_mut().find(|item| item.id == id) {
                item.targets = targets;
            }
        }
        for (id, targets) in self.plans {
            if let Some(plan) = data.update_plans.iter_mut().find(|plan| plan.id == id) {
                plan.targets = targets;
            }
        }
        for (id, steps) in self.actions {
            if let Some(action) = data.actions.get_mut(&id) {
                action.targets.clear();
                for step in &steps {
                    if !action.targets.contains(&step.target) {
                        action.targets.push(step.target.clone());
                    }
                }
                action.steps = steps;
            }
        }
    }
}

/// What changed, for the audit log.
fn describe(before: &GroupRecord, after: &GroupRecord) -> String {
    let mut changes = Vec::new();
    if before.name != after.name {
        changes.push(format!("Renamed from {} to {}.", before.name, after.name));
    }
    if before.description != after.description {
        changes.push("Changed the description.".to_owned());
    }
    for (word, now, other) in [("Added", after, before), ("Removed", before, after)] {
        let ids = now.asset_ids.iter();
        let ids: Vec<String> = ids
            .filter(|id| !other.asset_ids.contains(id))
            .cloned()
            .collect();
        if !ids.is_empty() {
            changes.push(format!("{word} {}.", listed(&ids)));
        }
    }
    changes.join(" ")
}

impl FleetApiState {
    fn group(&self, id: &str) -> Result<GroupRecord, ApiError> {
        self.read(|data| data.groups.get(id).cloned())
            .ok_or_else(|| ApiError::not_found(NOT_FOUND))
    }

    async fn edit_group(
        &self,
        id: &str,
        req: EditGroupRequest,
        actor: &str,
    ) -> Result<GroupRecord, ApiError> {
        let _one_at_a_time = self.group_changes.lock().await;
        let before = self.group(id)?;
        if req.version.is_empty() {
            return Err(ApiError::bad_request(
                "Send the version of the group that you changed.",
            ));
        }
        if req.version != version(&before) {
            return Err(ApiError::conflict(
                "Somebody else changed this group. Load it again, then repeat your change.",
            )
            .with_code("group_changed"));
        }
        let devices = self.known_devices().await?;
        let mut after = before.clone();
        if let Some(name) = req.name {
            let name = require_trimmed(&name, "group name", MAX_NAME_LEN);
            after.name = name.map_err(ApiError::bad_request)?;
            if after.name != before.name {
                self.check_group_name(&devices, &after.name, Some(id))?;
                after.slug = slugify_ascii(&after.name);
            }
        }
        if let Some(description) = req.description {
            let description = optional_trimmed(&description, "description", MAX_DESC_LEN);
            after.description = description.map_err(ApiError::bad_request)?;
        }
        let new_members = req.asset_ids.is_some();
        if let Some(ids) = req.asset_ids {
            let ids = normalize_unique_list(&ids, "asset_ids", MAX_GROUP_ASSETS, MAX_ID_LEN, true);
            after.asset_ids = Self::group_members(&devices, ids.map_err(ApiError::bad_request)?)?;
            after.node_count = after.asset_ids.len() as u32;
        }
        if version(&after) == req.version {
            return Ok(before);
        }
        after.updated_unix = unix_now();

        let renamed = if after.name == before.name {
            Renamed::default()
        } else {
            self.read(|data| Renamed::find(data, &before, &after.name))
        };
        if let Some(pg) = &self.pg {
            let edit = PgGroupEdit {
                group: group_row(&after),
                members: new_members.then(|| after.asset_ids.clone()),
                schedule_targets: rows(&renamed.schedules),
                action_steps: rows(&renamed.actions),
                plan_targets: rows(&renamed.plans),
            };
            pg.groups.edit_group(&edit).await.map_err(not_saved)?;
        }
        self.write(|data| {
            // A maintenance window can end at the same moment, so those stay as they are.
            if let Some(group) = data.groups.get_mut(id) {
                group.name.clone_from(&after.name);
                group.slug.clone_from(&after.slug);
                group.description.clone_from(&after.description);
                group.asset_ids.clone_from(&after.asset_ids);
                group.node_count = after.node_count;
                group.updated_unix = after.updated_unix;
            }
            renamed.apply(data);
        });
        self.edit_live_group(&before, &after);
        let audit = &self.audit;
        audit
            .record_for(
                actor,
                "group.update",
                id,
                "succeeded",
                &describe(&before, &after),
            )
            .await;
        self.group(id)
    }

    /// Keeps maintenance windows and the names that devices may not use in step.
    fn edit_live_group(&self, before: &GroupRecord, after: &GroupRecord) {
        let Some(live) = &self.live_groups else {
            return;
        };
        let live = live.read().unwrap_or_else(PoisonError::into_inner);
        let (name, description) = (Some(after.name.as_str()), Some(after.description.as_str()));
        let updated = live.update_group(&after.id, name, description, None, after.updated_unix);
        if let Err(err) = updated {
            eprintln!("labtether-hub: group {} not loaded: {err}", after.id);
        }
        for id in &before.asset_ids {
            if !after.asset_ids.contains(id) {
                let _ = live.remove_member(&after.id, id);
            }
        }
        for id in &after.asset_ids {
            let _ = live.add_member(&after.id, id);
        }
    }

    async fn remove_group(&self, id: &str, actor: &str) -> Result<(), ApiError> {
        let _one_at_a_time = self.group_changes.lock().await;
        let group = self.group(id)?;
        let users = self.group_users(&group);
        if !users.is_empty() {
            return Err(ApiError::conflict(format!(
                "{} is still used by {}. Delete those first.",
                group.name,
                listed(&users)
            ))
            .with_code("group_in_use"));
        }
        if let Some(pg) = &self.pg {
            // Its members and maintenance windows go with it.
            pg.groups.delete_group(id).await.map_err(not_saved)?;
        }
        self.write(|data| data.groups.remove(id));
        if let Some(live) = &self.live_groups {
            let live = live.read().unwrap_or_else(PoisonError::into_inner);
            let _ = live.delete_group(id);
        }
        let audit = &self.audit;
        audit
            .record_for(actor, "group.delete", id, "succeeded", &group.name)
            .await;
        Ok(())
    }

    /// Names everything that would run against the group, or is limited to it.
    fn group_users(&self, group: &GroupRecord) -> Vec<String> {
        let any = |targets: &[String]| targets.iter().any(|target| means(target, group));
        let mut users = self.read(|data| {
            let schedules = data.schedules.iter().filter(|item| any(&item.targets));
            let actions = data.actions.values().filter(|item| any(&item.targets));
            let plans = data.update_plans.iter();
            let plans = plans.filter(|plan| can_still_run(&plan.status) && any(&plan.targets));
            let schedules = schedules.map(|item| format!("schedule {}", item.name));
            let actions = actions.map(|item| format!("action {}", item.name));
            let plans = plans.map(|plan| format!("update plan {}", plan.name));
            schedules.chain(actions).chain(plans).collect::<Vec<_>>()
        });
        if let Some(alerting) = &self.alerting {
            let alerting = alerting.read().unwrap_or_else(PoisonError::into_inner);
            let now = unix_now();
            let named = |target: &Option<String>| target.as_ref().is_some_and(|t| means(t, group));
            let rules = alerting.list_rules().into_iter();
            let rules = rules.filter(|rule| named(&rule.scope_asset_id));
            users.extend(rules.map(|rule| format!("alert rule {}", rule.name)));
            let silences = alerting.list_silences().into_iter();
            let silences =
                silences.filter(|s| !s.cancelled && s.ends_unix > now && named(&s.asset_id));
            users.extend(silences.map(|silence| match silence.reason.as_str() {
                "" => "an alert silence".to_owned(),
                reason => format!("alert silence {reason}"),
            }));
        }
        users
    }
}

fn rows<T: Serialize>(items: &[(String, T)]) -> Vec<(String, serde_json::Value)> {
    items
        .iter()
        .map(|(id, value)| (id.clone(), json!(value)))
        .collect()
}
