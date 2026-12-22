//! Services: list, add, change and delete.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::endpoints::ServiceSummary;
use labtether_client_core::hub_records::WebServiceRecord;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::access;
use crate::edits::{Editable, changed, changes, finish, not_saved, optional, renamed, required};
use crate::http_util::random_id;
use crate::routes_fleet::validate_http_url;

use super::pg_sync::persist_web_service;
use super::validation::{check_text, parse_optional_id};
use super::{
    ApiError, CompatRecords, MAX_FIELD_LEN, MAX_ID_LEN, MAX_NAME_LEN, V2CompatState,
    read_json_body, require_bearer, upsert_item,
};

const NOT_FOUND: &str = "This service no longer exists.";
const SUCCEEDED: &str = "succeeded";
/// The status of a service that no client gave one.
const UNKNOWN: &str = "unknown";

impl Editable for ServiceSummary {
    fn fields(&self) -> Value {
        json!([self.name, self.category, self.host_asset_id, self.url])
    }
}

/// Body of `PATCH /api/v2/web-services/{id}`. A field that is left out stays as it is.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditServiceRequest {
    #[serde(default)]
    version: String,
    name: Option<String>,
    category: Option<String>,
    host_asset_id: Option<String>,
    /// Empty for a service without an address.
    url: Option<String>,
}

pub(super) async fn list_web_services(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<Vec<WebServiceRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let services = state.read_records(|records| {
        let services = records.web_services.iter().cloned();
        services.map(|service| records.answer(service)).collect()
    });
    Ok(Json(services))
}

/// Adds a service, or replaces the one with the id in the body.
pub(super) async fn upsert_web_service(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<WebServiceRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: ServiceSummary = read_json_body(body).await?;
    let id = parse_optional_id(&req.id)?;
    let status = check_text(&req.status, "status", MAX_FIELD_LEN, false)?;
    let mut service = checked(req)?;
    service.status = if status.is_empty() {
        UNKNOWN.to_owned()
    } else {
        status
    };
    let actor = access::actor();
    let saved = finish(async move {
        let _one_at_a_time = state.changes.lock().await;
        // Two lists of services share one table, so a counter could give an id twice.
        service.id = match id {
            Some(id) => id,
            None => {
                state.check_device(&service.host_asset_id).await?;
                random_id("svc")
            }
        };
        let saved = state.save_service(service).await?;
        let (audit, service) = (&state.audit, &saved.summary);
        audit
            .record_for(
                &actor,
                "service.create",
                &service.id,
                SUCCEEDED,
                &service.name,
            )
            .await;
        Ok(saved)
    });
    Ok((StatusCode::CREATED, Json(saved.await?)))
}

pub(super) async fn update_web_service(
    State(state): State<V2CompatState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<WebServiceRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: EditServiceRequest = read_json_body(body).await?;
    let actor = access::actor();
    let saved = finish(async move {
        let _one_at_a_time = state.changes.lock().await;
        let before = state.service(&id)?;
        before.check_version(&req.version, "service")?;
        let old = before.clone();
        let after = checked(ServiceSummary {
            name: req.name.unwrap_or(old.name),
            category: req.category.unwrap_or(old.category),
            host_asset_id: req.host_asset_id.unwrap_or(old.host_asset_id),
            url: req.url.or(old.url),
            status: old.status,
            id: old.id,
        })?;
        if after.host_asset_id != before.host_asset_id {
            state.check_device(&after.host_asset_id).await?;
        }
        let what = changes([
            renamed(&before.name, &after.name),
            changed(&before.category, &after.category, "the category"),
            changed(&before.host_asset_id, &after.host_asset_id, "the device"),
            changed(&before.url, &after.url, "the address"),
        ]);
        if what.is_empty() {
            return Ok(state.read_records(|records| records.answer(before)));
        }
        let detail = format!("{}: {what}", after.name);
        let saved = state.save_service(after).await?;
        let audit = &state.audit;
        audit
            .record_for(&actor, "service.update", &id, SUCCEEDED, &detail)
            .await;
        Ok(saved)
    });
    Ok(Json(saved.await?))
}

pub(super) async fn delete_web_service(
    State(state): State<V2CompatState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    let work = finish(async move {
        let _one_at_a_time = state.changes.lock().await;
        let service = state.service(&id)?;
        if let Some(pg) = &state.pg {
            let deleted = pg.telemetry_ops.delete_service(&id).await;
            deleted.map_err(not_saved)?;
        }
        state.write_records(|r| r.web_services.retain(|known| known.id != id));
        let (audit, name) = (&state.audit, &service.name);
        audit
            .record_for(&actor, "service.delete", &id, SUCCEEDED, name)
            .await;
        Ok(())
    });
    work.await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Checks what a person entered.
fn checked(service: ServiceSummary) -> Result<ServiceSummary, ApiError> {
    let url = service.url.as_deref().map(str::trim);
    let url = url.filter(|url| !url.is_empty()).map(validate_http_url);
    let category = optional(&service.category, "category", MAX_FIELD_LEN)?;
    Ok(ServiceSummary {
        name: required(&service.name, "name", "a name", MAX_NAME_LEN)?,
        category: if category.is_empty() {
            "Other".to_owned()
        } else {
            category
        },
        host_asset_id: required(
            &service.host_asset_id,
            "host_asset_id",
            "a device",
            MAX_ID_LEN,
        )?,
        url: url
            .transpose()
            .map_err(|why| ApiError::bad_request(why).at("url"))?,
        ..service
    })
}

impl CompatRecords {
    /// Adds what the newest health check of the same address found.
    fn answer(&self, summary: ServiceSummary) -> WebServiceRecord {
        let same = |target: &str| {
            let url = summary.url.as_deref().map(|url| url.trim_end_matches('/'));
            url.is_some_and(|url| url.eq_ignore_ascii_case(target.trim_end_matches('/')))
        };
        let checks = self.synthetic_checks.iter();
        let checks = checks.filter(|check| check.enabled && same(&check.target));
        let results = checks.filter_map(|check| self.check_results.get(&check.id));
        let newest = results.max_by_key(|result| result.checked_unix);
        let state = match newest {
            Some(result) if result.up => "up",
            Some(_) => "down",
            None => "not_checked",
        };
        WebServiceRecord {
            state: state.to_owned(),
            checked_unix: newest.map(|result| result.checked_unix),
            version: summary.version(),
            summary,
        }
    }
}

impl V2CompatState {
    fn service(&self, id: &str) -> Result<ServiceSummary, ApiError> {
        let services = self.web_services().into_iter();
        let mut services = services.filter(|service| service.id == id);
        services
            .next()
            .ok_or_else(|| ApiError::not_found(NOT_FOUND))
    }

    async fn check_device(&self, id: &str) -> Result<(), ApiError> {
        let Some(devices) = &self.devices else {
            return Ok(());
        };
        let known = devices.list().await.map_err(not_saved)?;
        if known.iter().any(|device| device.asset_id == id) {
            return Ok(());
        }
        let why = format!("There is no device {id} on this Hub.");
        Err(ApiError::bad_request(why).at("host_asset_id"))
    }

    async fn save_service(&self, service: ServiceSummary) -> Result<WebServiceRecord, ApiError> {
        if let Some(pg) = &self.pg {
            persist_web_service(pg, &service).await?;
        }
        self.write_records(|r| {
            let id = service.id.clone();
            let saved = upsert_item(&mut r.web_services, service, |item| item.id == id);
            saved.map(|(_, Json(service))| r.answer(service))
        })
    }
}
