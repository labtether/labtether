//! Webhooks in PostgreSQL. Their signing secrets are encrypted with the Hub's key.

use labtether_client_core::hub_records::WebhookDelivery;
use labtether_hub_db::pg_automation::{PgWebhookDeliveryRow, PgWebhookRow};
use labtether_hub_db::pg_record_edits::PgWebhookEdit;
use labtether_hub_db::unix_now;

use crate::data_key::{DataKey, is_sealed_text};
use crate::edits::not_saved;
use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;

use super::FleetData;
use super::models::WebhookRecord;
use super::pg_sync::known;
use super::webhooks::{NOT_FOUND, SECRET_UNREADABLE};

/// Where the signing secrets of webhooks belong, as [`DataKey::seal`] understands it.
const WEBHOOK_SCOPE: &str = "webhook";

pub(super) async fn hydrate_webhooks(
    pg: &PgHubRepos,
    key: &DataKey,
    data: &mut FleetData,
) -> Result<(), String> {
    let webhooks = pg
        .automation
        .list_webhooks()
        .await
        .map_err(|e| format!("hydrate webhooks: {e}"))?;
    let deliveries = pg
        .automation
        .list_last_webhook_deliveries()
        .await
        .map_err(|e| format!("hydrate webhook deliveries: {e}"))?;
    data.webhook_secrets.clear();
    for webhook in &webhooks {
        let secret = load_webhook_secret(pg, key, webhook).await;
        data.webhook_secrets.insert(webhook.id.clone(), secret);
    }
    data.webhooks = webhooks
        .into_iter()
        .map(|w| WebhookRecord {
            last_triggered_unix: w.last_triggered_unix,
            last_delivery: deliveries
                .iter()
                .find(|delivery| delivery.webhook_id == w.id)
                .map(last_delivery),
            id: w.id,
            name: w.name,
            url: w.url,
            events: w.events,
            has_secret: !w.secret_ciphertext.is_empty(),
            enabled: w.enabled,
            created_by: w.created_by,
            owner_user_id: w.owner_user_id,
            created_by_key_id: w.created_by_key_id,
            created_unix: w.created_unix,
        })
        .collect();
    Ok(())
}

/// Returns the signing secret of a webhook, or `None` when the key does not open it.
///
/// Older versions stored it unencrypted. Such a secret is encrypted now. When that fails,
/// it stays as it is and keeps working, and the next start tries again.
async fn load_webhook_secret(pg: &PgHubRepos, key: &DataKey, row: &PgWebhookRow) -> Option<String> {
    let stored = &row.secret_ciphertext;
    if stored.is_empty() {
        return Some(String::new());
    }
    if is_sealed_text(stored) {
        let secret = key.open_text(WEBHOOK_SCOPE, &row.id, stored);
        if secret.is_none() {
            eprintln!("labtether-hub: webhook {}: {SECRET_UNREADABLE}", row.name);
        }
        return secret;
    }
    let sealed = match key.seal_text(WEBHOOK_SCOPE, &row.id, stored) {
        Ok(sealed) if key.open_text(WEBHOOK_SCOPE, &row.id, &sealed).as_ref() == Some(stored) => {
            sealed
        }
        _ => {
            eprintln!(
                "labtether-hub: the secret of webhook {} is still stored unencrypted, because the Hub has no usable encryption key.",
                row.name
            );
            return Some(stored.clone());
        }
    };
    let saved = pg
        .automation
        .replace_webhook_secret(&row.id, stored, &sealed)
        .await;
    if let Err(err) = saved {
        eprintln!(
            "labtether-hub: the secret of webhook {} is still stored unencrypted: {err}",
            row.name
        );
    }
    Some(stored.clone())
}

fn last_delivery(row: &PgWebhookDeliveryRow) -> WebhookDelivery {
    WebhookDelivery {
        ok: row.status == "delivered",
        http_status: row.http_status.and_then(|code| u16::try_from(code).ok()),
        error: known(row.last_error.clone()),
        event: row.event_type.clone(),
        sent_unix: row.updated_unix,
    }
}

pub(super) async fn persist_webhook(
    pg: &PgHubRepos,
    record: &WebhookRecord,
    key: &DataKey,
    secret: &str,
) -> Result<(), ApiError> {
    let sealed = seal(key, &record.id, secret)?;
    pg.automation
        .upsert_webhook(&PgWebhookRow {
            id: record.id.clone(),
            name: record.name.clone(),
            url: record.url.clone(),
            secret_ciphertext: sealed,
            events: record.events.clone(),
            allow_private: true,
            enabled: record.enabled,
            max_attempts: 5,
            created_by: record.created_by.clone(),
            owner_user_id: record.owner_user_id.clone(),
            created_by_key_id: record.created_by_key_id.clone(),
            created_unix: record.created_unix,
            updated_unix: record.created_unix,
            last_triggered_unix: None,
        })
        .await
        .map_err(not_saved)
}

fn seal(key: &DataKey, id: &str, secret: &str) -> Result<String, ApiError> {
    if secret.is_empty() {
        return Ok(String::new());
    }
    let sealed = key.seal_text(WEBHOOK_SCOPE, id, secret);
    sealed.map_err(ApiError::conflict)
}

/// Saves what a person changed. Without a new `secret` the stored one stays.
pub(super) async fn save_edit(
    pg: &PgHubRepos,
    record: &WebhookRecord,
    key: &DataKey,
    secret: Option<&str>,
) -> Result<(), ApiError> {
    let sealed = secret.map(|secret| seal(key, &record.id, secret));
    let sealed = sealed.transpose()?;
    let edit = PgWebhookEdit {
        id: &record.id,
        name: &record.name,
        url: &record.url,
        events: &record.events,
        secret_ciphertext: sealed.as_deref(),
        now_unix: unix_now(),
    };
    let known = pg.automation.edit_webhook(&edit).await.map_err(not_saved)?;
    if known {
        Ok(())
    } else {
        Err(ApiError::not_found(NOT_FOUND))
    }
}
