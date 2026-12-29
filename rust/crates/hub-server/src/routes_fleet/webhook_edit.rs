//! Webhooks: list, add, change and delete.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use labtether_hub_core::automation::{WebhookPolicy, validate_webhook_url};
use labtether_hub_db::unix_now;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::access;
use crate::daemons::scheduler::REFUSED_ADDRESS;
use crate::edits::{
    Editable, Versioned, changed, changes, finish, not_saved, optional, renamed, required,
};
use crate::http_util::no_store_json;

use super::models::{CreateWebhookRequest, MAX_NAME_LEN, MAX_SECRET_LEN, WebhookRecord};
use super::ownership::caller_ownership;
use super::runs::SUCCEEDED;
use super::validation::{normalize_events, validate_http_url};
use super::webhooks::NOT_FOUND;
use super::{
    ApiError, FleetApiState, MAX_REQUEST_BYTES, pg_webhooks, read_json_body, require_bearer,
};

const SECRET_BYTES: usize = 32;

impl Editable for WebhookRecord {
    fn fields(&self) -> Value {
        json!([self.name, self.url, self.events])
    }
}

/// Body of `PATCH /api/v2/webhooks/{id}`. A field that is left out stays as it is.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditWebhookRequest {
    #[serde(default)]
    version: String,
    name: Option<String>,
    url: Option<String>,
    events: Option<Vec<String>>,
    /// Replaces the secret by one that the Hub makes. The answer holds it this once.
    #[serde(default)]
    make_secret: bool,
}

/// A webhook, and its secret when the Hub made one for this request.
#[derive(Serialize)]
struct SavedWebhook {
    #[serde(flatten)]
    webhook: Versioned<WebhookRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
}

fn new_secret() -> String {
    let mut bytes = [0_u8; SECRET_BYTES];
    aws_lc_rs::rand::fill(&mut bytes).expect("system random generator");
    format!("whsec_{}", data_encoding::HEXLOWER.encode(&bytes))
}

pub(super) async fn list_webhooks(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Versioned<WebhookRecord>>>, ApiError> {
    require_bearer(&state, &headers)?;
    let webhooks = state.read(|data| data.webhooks.clone());
    Ok(Json(webhooks.into_iter().map(Versioned::from).collect()))
}

pub(super) async fn create_webhook(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateWebhookRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let made = req.make_secret.then(new_secret);
    let secret = match &made {
        Some(secret) => secret.clone(),
        None => req.secret,
    };
    optional(&secret, "secret", MAX_SECRET_LEN)?;
    let (owner_user_id, created_by_key_id) = caller_ownership();
    let mut record = WebhookRecord {
        id: String::new(),
        name: read_name(&req.name)?,
        url: read_url(&req.url)?,
        events: read_events(&req.events)?,
        has_secret: !secret.is_empty(),
        enabled: req.enabled,
        created_by: access::actor(),
        owner_user_id,
        created_by_key_id,
        created_unix: unix_now(),
        last_triggered_unix: None,
        last_delivery: None,
    };
    let saved = finish(async move {
        let _one_at_a_time = state.group_changes.lock().await;
        record.id = state.write(|data| data.next_prefixed_id("wh"));
        if let Some(pg) = &state.pg {
            pg_webhooks::persist_webhook(pg, &record, &state.key.get(), &secret).await?;
        }
        state.write(|data| {
            data.webhooks.push(record.clone());
            data.webhook_secrets.insert(record.id.clone(), Some(secret));
        });
        let (actor, audit) = (&record.created_by, &state.audit);
        audit
            .record_for(actor, "webhook.create", &record.id, SUCCEEDED, &record.name)
            .await;
        Ok(record)
    });
    let webhook = saved.await?.into();
    let answer = SavedWebhook {
        webhook,
        secret: made,
    };
    Ok(no_store_json(StatusCode::CREATED, answer))
}

pub(super) async fn update_webhook(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_bearer(&state, &headers)?;
    let req: EditWebhookRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let actor = access::actor();
    let saved = finish(async move { state.edit_webhook(&id, req, &actor).await });
    Ok(no_store_json(StatusCode::OK, saved.await?))
}

pub(super) async fn delete_webhook(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    let work = finish(async move {
        let _one_at_a_time = state.group_changes.lock().await;
        let found = state.change_webhook(&id, |_| ());
        let webhook = found.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        if let Some(pg) = &state.pg {
            let deleted = pg.automation.delete_webhook(&id).await;
            deleted.map_err(not_saved)?;
        }
        state.write(|data| {
            data.webhooks.retain(|webhook| webhook.id != id);
            data.webhook_secrets.remove(&id);
        });
        let (audit, name) = (&state.audit, &webhook.name);
        audit
            .record_for(&actor, "webhook.delete", &id, SUCCEEDED, name)
            .await;
        Ok(())
    });
    work.await?;
    Ok(StatusCode::NO_CONTENT)
}

fn read_name(name: &str) -> Result<String, ApiError> {
    required(name, "name", "a name", MAX_NAME_LEN)
}

fn read_url(url: &str) -> Result<String, ApiError> {
    let refuse = |why: String| ApiError::bad_request(why).at("url");
    let url = validate_http_url(url).map_err(refuse)?;
    // The same rules are checked again each time a webhook is sent.
    validate_webhook_url(&url, WebhookPolicy::allow_private_http())
        .map_err(|_| refuse(REFUSED_ADDRESS.to_owned()))?;
    Ok(url)
}

fn read_events(events: &[String]) -> Result<Vec<String>, ApiError> {
    normalize_events(events).map_err(|why| ApiError::bad_request(why).at("events"))
}

impl FleetApiState {
    async fn edit_webhook(
        &self,
        id: &str,
        req: EditWebhookRequest,
        actor: &str,
    ) -> Result<SavedWebhook, ApiError> {
        let _one_at_a_time = self.group_changes.lock().await;
        let found = self.change_webhook(id, |_| ());
        let before = found.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        before.check_version(&req.version, "webhook")?;
        let mut after = before.clone();
        if let Some(name) = req.name {
            after.name = read_name(&name)?;
        }
        if let Some(url) = req.url {
            after.url = read_url(&url)?;
        }
        if let Some(events) = req.events {
            after.events = read_events(&events)?;
        }
        let secret = req.make_secret.then(new_secret);
        if after == before && secret.is_none() {
            return Ok(SavedWebhook {
                webhook: before.into(),
                secret,
            });
        }
        if let Some(pg) = &self.pg {
            pg_webhooks::save_edit(pg, &after, &self.key.get(), secret.as_deref()).await?;
        }
        if let Some(secret) = &secret {
            self.write(|data| {
                let secrets = &mut data.webhook_secrets;
                secrets.insert(id.to_owned(), Some(secret.clone()));
            });
        }
        // A delivery can end at the same moment, so its result stays as it is.
        let after = self.change_webhook(id, |known| {
            known.name.clone_from(&after.name);
            known.url.clone_from(&after.url);
            known.events.clone_from(&after.events);
            known.has_secret |= secret.is_some();
        });
        let after = after.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        let what = changes([
            renamed(&before.name, &after.name),
            changed(&before.url, &after.url, "the address"),
            changed(&before.events, &after.events, "the events"),
            secret.is_some().then(|| "Made a new secret.".to_owned()),
        ]);
        let (audit, detail) = (&self.audit, format!("{}: {what}", after.name));
        audit
            .record_for(actor, "webhook.update", id, SUCCEEDED, &detail)
            .await;
        Ok(SavedWebhook {
            webhook: after.into(),
            secret,
        })
    }
}
