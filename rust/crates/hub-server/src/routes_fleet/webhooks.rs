//! Webhooks: add, turn on and off, test, delete, and send events to them.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::hub_records::WebhookDelivery;
use labtether_hub_core::automation::WebhookPolicy;
use labtether_hub_db::pg_automation::PgWebhookDeliveryRow;
use labtether_hub_db::unix_now;
use serde_json::{Value, json};

use crate::access;
use crate::daemons::scheduler::{DeliveryOutcome, WebhookDispatcher};
use crate::http_util::{finish_or_continue, random_id};

use super::models::{CreateWebhookRequest, MAX_NAME_LEN, MAX_SECRET_LEN, WebhookRecord};
use super::runs::{FAILED, SUCCEEDED};
use super::validation::{normalize_events, require_trimmed, validate_http_url};
use super::{
    ApiError, FleetApiState, MAX_REQUEST_BYTES, pg_webhooks, read_json_body, require_bearer,
};

const NOT_FOUND: &str = "This webhook no longer exists.";
pub(super) const SECRET_UNREADABLE: &str = "The secret of this webhook cannot be read, because the Hub's encryption key is missing or has changed. Put the old key back and restart the Hub, or delete the webhook and add it again.";
const TEST_EVENT: &str = "webhook.test";
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// Waits before each try of an event.
const TRIES: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_secs(5),
    Duration::from_secs(30),
];

pub(super) async fn list_webhooks(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<WebhookRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.read(|data| data.webhooks.clone())))
}

pub(super) async fn create_webhook(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<WebhookRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateWebhookRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let name =
        require_trimmed(&req.name, "webhook name", MAX_NAME_LEN).map_err(ApiError::bad_request)?;
    let url = validate_http_url(&req.url).map_err(ApiError::bad_request)?;
    let events = normalize_events(&req.events).map_err(ApiError::bad_request)?;
    if req.secret.len() > MAX_SECRET_LEN {
        return Err(ApiError::bad_request(format!(
            "secret exceeds {MAX_SECRET_LEN} characters"
        )));
    }

    let record = WebhookRecord {
        id: state.write(|data| data.next_prefixed_id("wh")),
        name,
        url,
        events,
        has_secret: !req.secret.is_empty(),
        enabled: req.enabled,
        created_by: access::actor(),
        created_unix: unix_now(),
        last_triggered_unix: None,
        last_delivery: None,
    };
    if let Some(pg) = &state.pg {
        pg_webhooks::persist_webhook(pg, &record, &state.key.get(), &req.secret).await?;
    }
    state.write(|data| {
        data.webhooks.push(record.clone());
        data.webhook_secrets
            .insert(record.id.clone(), Some(req.secret));
    });
    let audit = &state.audit;
    audit
        .record("webhook.create", &record.id, SUCCEEDED, &record.name)
        .await;
    Ok((StatusCode::CREATED, Json(record)))
}

pub(super) async fn enable_webhook(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<WebhookRecord>, ApiError> {
    set_enabled(&state, &headers, &id, true).await
}

pub(super) async fn disable_webhook(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<WebhookRecord>, ApiError> {
    set_enabled(&state, &headers, &id, false).await
}

async fn set_enabled(
    state: &FleetApiState,
    headers: &HeaderMap,
    id: &str,
    enabled: bool,
) -> Result<Json<WebhookRecord>, ApiError> {
    require_bearer(state, headers)?;
    let record = state
        .change_webhook(id, |record| record.enabled = enabled)
        .ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
    if let Some(pg) = &state.pg {
        pg.automation
            .set_webhook_enabled(id, enabled, unix_now())
            .await
            .map_err(|err| ApiError::internal(format!("persist webhook: {err}")))?;
    }
    let action = if enabled {
        "webhook.enable"
    } else {
        "webhook.disable"
    };
    let audit = &state.audit;
    audit.record(action, id, SUCCEEDED, &record.name).await;
    Ok(Json(record))
}

pub(super) async fn delete_webhook(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let record = state
        .change_webhook(&id, |_| ())
        .ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
    if let Some(pg) = &state.pg {
        pg.automation
            .delete_webhook(&id)
            .await
            .map_err(|err| ApiError::internal(format!("delete webhook: {err}")))?;
    }
    state.write(|data| {
        data.webhooks.retain(|webhook| webhook.id != id);
        data.webhook_secrets.remove(&id);
    });
    let audit = &state.audit;
    audit
        .record("webhook.delete", &id, SUCCEEDED, &record.name)
        .await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn test_webhook(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<WebhookDelivery>, ApiError> {
    require_bearer(&state, &headers)?;
    let webhook = state
        .change_webhook(&id, |_| ())
        .ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
    if !webhook.enabled {
        return Err(ApiError::conflict("This webhook is off."));
    }
    let body = json!({
        "event": TEST_EVENT,
        "sent_unix": unix_now(),
        "data": { "message": format!("Test from LabTether for {}", webhook.name) },
    });
    let actor = access::actor();
    let work = async move {
        let delivery = state.send_once(&webhook, TEST_EVENT, &body).await?;
        let status = if delivery.ok { SUCCEEDED } else { FAILED };
        let detail = delivery.error.clone().unwrap_or_default();
        let audit = &state.audit;
        audit
            .record_for(&actor, "webhook.test", &webhook.id, status, &detail)
            .await;
        Ok(delivery)
    };
    finish_or_continue(work)
        .await?
        .unwrap_or_else(|| {
            Err(ApiError::gateway_timeout(
                "The other server did not answer.",
            ))
        })
        .map(Json)
}

/// Whether a webhook with these filters wants `event`. No filter means every event.
fn wants(filters: &[String], event: &str) -> bool {
    filters.is_empty()
        || filters.iter().any(|filter| {
            filter == "*"
                || filter == event
                || filter
                    .strip_suffix(".*")
                    .and_then(|prefix| event.strip_prefix(prefix))
                    .is_some_and(|rest| rest.starts_with('.'))
                // The name that older versions offered.
                || (filter == "alert.firing" && event == "alert.opened")
        })
}

impl FleetApiState {
    fn change_webhook(
        &self,
        id: &str,
        change: impl FnOnce(&mut WebhookRecord),
    ) -> Option<WebhookRecord> {
        self.write(|data| {
            let record = data.webhooks.iter_mut().find(|item| item.id == id)?;
            change(record);
            Some(record.clone())
        })
    }

    /// Sends an event to every webhook that wants it, without waiting for the answers.
    pub(crate) fn send_event(&self, event: &str, data: &Value) {
        let body = Arc::new(json!({
            "event": event,
            "sent_unix": unix_now(),
            "data": data,
        }));
        let webhooks = self.read(|data| data.webhooks.clone());
        for webhook in webhooks {
            if webhook.enabled && wants(&webhook.events, event) {
                let (state, event, body) = (self.clone(), event.to_owned(), Arc::clone(&body));
                tokio::spawn(async move { state.send_with_retries(webhook, &event, &body).await });
            }
        }
    }

    async fn send_with_retries(&self, webhook: WebhookRecord, event: &str, body: &Value) {
        for wait in TRIES {
            tokio::time::sleep(wait).await;
            // It may have been turned off or deleted in the meantime.
            let still_on = self.read(|data| {
                let mut webhooks = data.webhooks.iter();
                webhooks.any(|item| item.id == webhook.id && item.enabled)
            });
            if !still_on {
                return;
            }
            match self.send_once(&webhook, event, body).await {
                Ok(delivery) if delivery.ok => return,
                Ok(_) => {}
                Err(err) => {
                    eprintln!("labtether-hub: webhook not sent: {}", err.message());
                    return;
                }
            }
        }
    }

    /// Sends `body` once and stores the answer as the webhook's last delivery.
    async fn send_once(
        &self,
        webhook: &WebhookRecord,
        event: &str,
        body: &Value,
    ) -> Result<WebhookDelivery, ApiError> {
        let dispatcher = self.dispatcher.get_or_init(|| {
            WebhookDispatcher::new(
                WebhookPolicy::allow_private_http(),
                SEND_TIMEOUT,
                false,
                None,
            )
            .map_err(|err| err.to_string())
        });
        let dispatcher = dispatcher
            .as_ref()
            .map_err(|err| ApiError::internal(err.clone()))?;
        let secret = self.read(|data| data.webhook_secrets.get(&webhook.id).cloned());
        let now = unix_now();
        let outcome = match secret {
            // Never send without the signature that the other side checks.
            Some(None) => DeliveryOutcome::not_sent(SECRET_UNREADABLE),
            secret => {
                let secret = secret.flatten().unwrap_or_default();
                dispatcher
                    .deliver_json(&webhook.url, &secret, body, now)
                    .await
            }
        };
        let delivery = WebhookDelivery {
            ok: outcome.delivered,
            http_status: outcome.status_code,
            error: outcome.error.clone(),
            event: event.to_owned(),
            sent_unix: now,
        };
        self.change_webhook(&webhook.id, |record| {
            record.last_triggered_unix = Some(now);
            record.last_delivery = Some(delivery.clone());
        });
        if let Err(err) = self.save_delivery(webhook, &delivery, &outcome, body).await {
            eprintln!("labtether-hub: webhook result not saved: {err}");
        }
        Ok(delivery)
    }

    async fn save_delivery(
        &self,
        webhook: &WebhookRecord,
        delivery: &WebhookDelivery,
        outcome: &DeliveryOutcome,
        body: &Value,
    ) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let sent = delivery.sent_unix;
        let row = PgWebhookDeliveryRow {
            id: random_id("whd"),
            webhook_id: webhook.id.clone(),
            event_type: delivery.event.clone(),
            payload: body.clone(),
            signature: outcome.signature.clone().unwrap_or_default(),
            status: if delivery.ok { "delivered" } else { "failed" }.to_owned(),
            attempt_count: 1,
            max_attempts: 1,
            http_status: delivery.http_status.map(i32::from),
            last_error: delivery.error.clone().unwrap_or_default(),
            next_attempt_unix: sent,
            created_unix: sent,
            updated_unix: sent,
            delivered_unix: delivery.ok.then_some(sent),
        };
        let automation = &pg.automation;
        automation
            .record_webhook_delivery(&row)
            .await
            .map_err(|err| err.to_string())?;
        automation
            .set_webhook_triggered(&webhook.id, sent)
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::wants;

    /// Risk: a webhook stays silent because its saved filter uses an older or shorter name.
    #[test]
    fn filters_match_older_and_shorter_names() {
        let only = |name: &str| vec![name.to_owned()];
        for filter in ["*", "alert.*", "alert.opened", "alert.firing"] {
            assert!(wants(&only(filter), "alert.opened"), "{filter}");
        }
        assert!(wants(&[], "agent.connected"));
        assert!(!wants(&only("alert.*"), "agent.connected"));
        assert!(!wants(&only("alert.firing"), "alert.resolved"));
    }
}
