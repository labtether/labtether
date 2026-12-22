//! What a person does with an incident.

use std::sync::Arc;

use labtether_client_core::incidents::{IncidentEdit, NewIncident};
use labtether_hub_core::incidents::{
    Incident, IncidentStatus, LogKind, MAX_LOG, Review, Severity, Source,
};
use labtether_hub_db::unix_now;

use super::{IncidentChange, Incidents, not_saved};
use crate::http_util::{ApiError, random_id};

const MAX_TITLE: usize = 120;
const MAX_TEXT: usize = 4_000;
const MAX_FOLLOW_UP: usize = 300;
const MAX_FOLLOW_UPS: usize = 50;
const MAX_DEVICES: usize = 100;

impl Incidents {
    pub(super) async fn open_by_hand(
        &self,
        new: NewIncident,
        actor: &str,
    ) -> Result<Arc<Incident>, ApiError> {
        let title = title(&new.title)?;
        let summary = text("description", &new.summary)?;
        let severity = match new.severity.trim() {
            "" => Severity::Medium,
            word => severity(word)?,
        };
        let devices = self.devices(new.device_ids, &[]).await?;
        let now = unix_now();
        let mut incident = Incident {
            id: random_id("inc"),
            title,
            hub_title: false,
            summary,
            status: IncidentStatus::Open,
            severity,
            source: Source::Person,
            devices,
            owner: String::new(),
            created_by: actor.to_owned(),
            opened_unix: now,
            updated_unix: now,
            resolved_unix: None,
            resolved_by: String::new(),
            alerts: Vec::new(),
            log: Vec::new(),
            review: Review::default(),
            revision: 1,
        };
        incident.log(now, LogKind::Opened, actor, "");
        let changing = self.change().await;
        self.make_room(&changing).await?;
        let saved = self
            .save(&changing, incident, IncidentChange::Opened, actor)
            .await?;
        drop(changing);
        self.write_down("incident.create", &saved).await;
        Ok(saved)
    }

    pub(super) async fn edit(
        &self,
        id: &str,
        edit: IncidentEdit,
        actor: &str,
    ) -> Result<Arc<Incident>, ApiError> {
        let changing = self.change().await;
        let known = self.find(id)?;
        if edit.revision.is_some_and(|seen| seen != known.revision) {
            return Err(ApiError::conflict(
                "Somebody changed this incident in the meantime. Look at it again, then save.",
            )
            .with_code("incident_changed"));
        }
        let mut incident = Incident::clone(&known);
        let mut done: Vec<(IncidentChange, &str)> = Vec::new();
        let now = unix_now();

        let changed = self.edit_facts(&mut incident, &edit).await?;
        if !changed.is_empty() {
            incident.log(now, LogKind::Changed, actor, changed.join(", "));
            done.push((IncidentChange::Edited, "incident.update"));
        }
        if edit_review(&mut incident.review, &edit)? {
            incident.log(now, LogKind::Reviewed, actor, "");
            done.push((IncidentChange::Edited, "incident.review"));
        }
        done.extend(change_state(&mut incident, &edit, actor, now)?);
        let Some(&(change, _)) = done.last() else {
            return Ok(known);
        };
        incident.revision += 1;
        let saved = self.save(&changing, incident, change, actor).await?;
        drop(changing);
        for (_, action) in done {
            self.write_down(action, &saved).await;
        }
        Ok(saved)
    }

    pub(super) async fn add_note(
        &self,
        id: &str,
        note: &str,
        actor: &str,
    ) -> Result<Arc<Incident>, ApiError> {
        let note = text("note", note)?;
        if note.is_empty() {
            return Err(ApiError::bad_request("The note is empty."));
        }
        let changing = self.change().await;
        let mut incident = Incident::clone(&*self.find(id)?);
        if incident.log.len() >= MAX_LOG {
            return Err(ApiError::conflict(
                "This incident has no room for more notes.",
            ));
        }
        incident.log(unix_now(), LogKind::Note, actor, note);
        let saved = self
            .save(&changing, incident, IncidentChange::Edited, actor)
            .await?;
        drop(changing);
        self.write_down("incident.note", &saved).await;
        Ok(saved)
    }

    pub(super) fn find(&self, id: &str) -> Result<Arc<Incident>, ApiError> {
        let gone = || ApiError::not_found("This incident does not exist any more.");
        self.get(id).ok_or_else(gone)
    }

    /// The audit log says who did something to which incident, never what they wrote.
    async fn write_down(&self, action: &str, incident: &Incident) {
        let audit = &self.inner.audit;
        audit
            .record(action, &incident.id, "applied", &incident.title)
            .await;
    }

    /// Changes what is known about the incident. Returns what changed, in words.
    async fn edit_facts(
        &self,
        incident: &mut Incident,
        edit: &IncidentEdit,
    ) -> Result<Vec<&'static str>, ApiError> {
        let mut changed = Vec::new();
        if let Some(new) = &edit.title
            && let new = title(new)?
            && new != incident.title
        {
            incident.title = new;
            incident.hub_title = false;
            changed.push("title");
        }
        if let Some(new) = &edit.summary
            && let new = text("description", new)?
            && new != incident.summary
        {
            incident.summary = new;
            changed.push("description");
        }
        if let Some(new) = &edit.severity
            && let new = severity(new)?
            && new != incident.severity
        {
            incident.severity = new;
            changed.push("severity");
        }
        if let Some(new) = &edit.device_ids {
            let new = self.devices(new.clone(), &incident.devices).await?;
            if new != incident.devices {
                incident.devices = new;
                changed.push("devices");
            }
        }
        Ok(changed)
    }

    /// Checks that the devices exist. One that an incident has already may be gone by now.
    async fn devices(&self, ids: Vec<String>, known: &[String]) -> Result<Vec<String>, ApiError> {
        if ids.len() > MAX_DEVICES.max(known.len()) {
            let message = format!("An incident can have {MAX_DEVICES} devices.");
            return Err(ApiError::bad_request(message));
        }
        let assets = self.inner.fleet.store.list_assets().await;
        let assets = assets.map_err(|err| not_saved(&err.to_string()))?;
        let mut devices = Vec::with_capacity(ids.len());
        for id in ids {
            let exists = known.contains(&id) || assets.iter().any(|asset| asset.asset_id == id);
            if !exists {
                return Err(ApiError::bad_request(
                    "One of these devices does not exist.",
                ));
            }
            if !devices.contains(&id) {
                devices.push(id);
            }
        }
        Ok(devices)
    }
}

/// Takes, gives back, resolves or reopens.
fn change_state(
    incident: &mut Incident,
    edit: &IncidentEdit,
    actor: &str,
    now: i64,
) -> Result<Option<(IncidentChange, &'static str)>, ApiError> {
    let wanted = match &edit.status {
        Some(word) => Some(IncidentStatus::parse(word).ok_or_else(|| {
            ApiError::bad_request("The state must be open, investigating or resolved.")
        })?),
        None => None,
    };
    let resolved = incident.is_resolved();
    let reopens = matches!(
        wanted,
        Some(IncidentStatus::Open | IncidentStatus::Investigating)
    );
    if resolved && reopens {
        incident.reopen(now, actor);
        return Ok(Some((IncidentChange::Reopened, "incident.reopen")));
    }
    if !resolved && wanted == Some(IncidentStatus::Resolved) {
        incident.resolve(now, actor);
        return Ok(Some((IncidentChange::Resolved, "incident.resolve")));
    }
    if resolved {
        return match edit.assigned_to_me {
            Some(_) => Err(ApiError::conflict("This incident is resolved.")),
            None => Ok(None),
        };
    }
    let nobody = incident.owner.is_empty();
    let takes = match edit.assigned_to_me {
        Some(mine) => mine && incident.owner != actor,
        None => nobody && wanted == Some(IncidentStatus::Investigating),
    };
    if takes {
        incident.take(now, actor);
        return Ok(Some((IncidentChange::Taken, "incident.take")));
    }
    let gives_back = edit.assigned_to_me == Some(false) || wanted == Some(IncidentStatus::Open);
    if gives_back && !nobody {
        incident.release(now, actor);
        return Ok(Some((IncidentChange::Released, "incident.release")));
    }
    Ok(None)
}

fn edit_review(review: &mut Review, edit: &IncidentEdit) -> Result<bool, ApiError> {
    let old = review.clone();
    if let Some(cause) = &edit.root_cause {
        review.root_cause = text("cause", cause)?;
    }
    if let Some(lessons) = &edit.lessons_learned {
        review.lessons_learned = text("text", lessons)?;
    }
    if let Some(items) = &edit.action_items {
        let items = items.iter().map(|item| item.trim());
        let items: Vec<&str> = items.filter(|item| !item.is_empty()).collect();
        if items.len() > MAX_FOLLOW_UPS {
            let message = format!("There is room for {MAX_FOLLOW_UPS} follow-ups.");
            return Err(ApiError::bad_request(message));
        }
        let read = |item: &str| {
            if item.chars().any(char::is_control) {
                return Err(ApiError::bad_request("A follow-up is one line of text."));
            }
            limited("follow-up", item, MAX_FOLLOW_UP)
        };
        review.follow_ups = items.into_iter().map(read).collect::<Result<_, _>>()?;
    }
    Ok(*review != old)
}

fn title(value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ApiError::bad_request("The incident needs a title."));
    }
    if value.chars().any(char::is_control) {
        return Err(ApiError::bad_request("The title is one line of text."));
    }
    limited("title", value, MAX_TITLE)
}

fn severity(word: &str) -> Result<Severity, ApiError> {
    Severity::parse(word)
        .ok_or_else(|| ApiError::bad_request("The severity must be low, medium, high or critical."))
}

fn text(what: &str, value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    let is_odd = |ch: char| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t');
    if value.chars().any(is_odd) {
        return Err(ApiError::bad_request(format!(
            "The {what} holds characters that are not text."
        )));
    }
    limited(what, value, MAX_TEXT)
}

fn limited(what: &str, value: &str, most: usize) -> Result<String, ApiError> {
    if value.chars().count() > most {
        return Err(ApiError::bad_request(format!(
            "The {what} is longer than {most} characters."
        )));
    }
    Ok(value.to_owned())
}
