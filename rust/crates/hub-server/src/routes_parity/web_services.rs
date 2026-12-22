//! Web Services v1 catalog, categories, overrides, sync, and alt-URL endpoints.

use std::collections::BTreeSet;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use labtether_hub_db::unix_now;
use serde::{Deserialize, Serialize};

use crate::http_util::{ApiError, read_json_body, read_optional_json_body, require_bearer};

use super::{MAX_REQUEST_BYTES, ParityApiState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebServiceOverride {
    pub host: String,
    pub service_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub updated_unix: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebServiceAltUrl {
    #[serde(default)]
    pub id: String,
    pub web_service_id: String,
    pub label: String,
    pub url: String,
    #[serde(default)]
    pub created_unix: i64,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct WebServiceItem {
    id: String,
    name: String,
    category: String,
    status: String,
    host_asset_id: String,
    url: Option<String>,
    hidden: bool,
    alt_urls: Vec<WebServiceAltUrl>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct WebServicesEnvelope {
    services: Vec<WebServiceItem>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct WebCategoriesEnvelope {
    categories: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct WebAltUrlsEnvelope {
    alt_urls: Vec<WebServiceAltUrl>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct WebSyncRequest {
    #[serde(default)]
    host_asset_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct WebSyncEnvelope {
    synced: bool,
    host_asset_id: Option<String>,
    count: usize,
}

pub(super) async fn list_web_services(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
) -> Result<Json<WebServicesEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let raw_services = state.v2_compat.web_services();
    let (overrides, alt_urls) =
        state.read_records(|r| (r.web_overrides.clone(), r.web_alt_urls.clone()));
    let services = raw_services
        .into_iter()
        .map(|svc| {
            let ov = overrides.get(&(svc.host_asset_id.clone(), svc.id.clone()));
            let alts = alt_urls
                .values()
                .filter(|u| u.web_service_id == svc.id)
                .cloned()
                .collect();
            WebServiceItem {
                id: svc.id,
                name: ov.and_then(|o| o.display_name.clone()).unwrap_or(svc.name),
                category: ov.and_then(|o| o.category.clone()).unwrap_or(svc.category),
                status: svc.status,
                host_asset_id: svc.host_asset_id,
                url: ov.and_then(|o| o.url.clone()).or(svc.url),
                hidden: ov.is_some_and(|o| o.hidden),
                alt_urls: alts,
            }
        })
        .collect();
    Ok(Json(WebServicesEnvelope { services }))
}

pub(super) async fn list_web_service_categories(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
) -> Result<Json<WebCategoriesEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let mut categories: BTreeSet<String> = state
        .v2_compat
        .web_services()
        .into_iter()
        .map(|s| s.category)
        .filter(|c| !c.trim().is_empty())
        .collect();
    state.read_records(|r| {
        for ov in r.web_overrides.values() {
            if let Some(cat) = &ov.category
                && !cat.trim().is_empty()
            {
                categories.insert(cat.trim().to_owned());
            }
        }
    });
    Ok(Json(WebCategoriesEnvelope {
        categories: categories.into_iter().collect(),
    }))
}

pub(super) async fn upsert_web_service_override(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<WebServiceOverride>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let mut req: WebServiceOverride = read_json_body(body, MAX_REQUEST_BYTES).await?;
    req.host = req.host.trim().to_owned();
    req.service_id = req.service_id.trim().to_owned();
    if req.host.is_empty() || req.service_id.is_empty() {
        return Err(ApiError::bad_request("host and service_id are required"));
    }
    req.updated_unix = unix_now();
    state.write_records(|r| {
        r.web_overrides
            .insert((req.host.clone(), req.service_id.clone()), req.clone());
    });
    Ok(Json(req))
}

pub(super) async fn delete_web_service_override(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let q = uri.query().unwrap_or_default();
    let host = query_param(q, "host")
        .ok_or_else(|| ApiError::bad_request("host query parameter is required"))?;
    let service_id = query_param(q, "service_id")
        .ok_or_else(|| ApiError::bad_request("service_id query parameter is required"))?;
    state.write_records(|r| {
        r.web_overrides.remove(&(host, service_id));
    });
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn sync_web_services(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<WebSyncEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let req: WebSyncRequest = read_optional_json_body(body, MAX_REQUEST_BYTES).await?;
    let host_filter = req
        .host_asset_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let count = state
        .v2_compat
        .web_services()
        .into_iter()
        .filter(|s| host_filter.as_deref().is_none_or(|h| s.host_asset_id == h))
        .count();
    Ok(Json(WebSyncEnvelope {
        synced: true,
        host_asset_id: host_filter,
        count,
    }))
}

pub(super) async fn list_web_service_alt_urls(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<WebAltUrlsEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let filter = query_param(uri.query().unwrap_or_default(), "web_service_id");
    let alt_urls = state.read_records(|r| {
        r.web_alt_urls
            .values()
            .filter(|item| filter.as_deref().is_none_or(|id| item.web_service_id == id))
            .cloned()
            .collect()
    });
    Ok(Json(WebAltUrlsEnvelope { alt_urls }))
}

pub(super) async fn create_web_service_alt_url(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<WebServiceAltUrl>), ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let mut req: WebServiceAltUrl = read_json_body(body, MAX_REQUEST_BYTES).await?;
    req.web_service_id = req.web_service_id.trim().to_owned();
    req.label = req.label.trim().to_owned();
    req.url = req.url.trim().to_owned();
    if req.web_service_id.is_empty()
        || !(req.url.starts_with("http://") || req.url.starts_with("https://"))
    {
        return Err(ApiError::bad_request(
            "web_service_id and http(s) url are required",
        ));
    }
    req.created_unix = unix_now();
    let created = state.write_records(|r| {
        if req.id.trim().is_empty() {
            req.id = r.next_id("alt");
        }
        r.web_alt_urls.insert(req.id.clone(), req.clone());
        req
    });
    Ok((StatusCode::CREATED, Json(created)))
}

pub(super) async fn delete_web_service_alt_url(
    State(state): State<ParityApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let removed = state.write_records(|r| r.web_alt_urls.remove(id.trim()).is_some());
    if !removed {
        return Err(ApiError::not_found(format!("alt url '{id}' not found")));
    }
    Ok(StatusCode::NO_CONTENT)
}

fn query_param(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == key && !v.trim().is_empty()).then(|| v.trim().to_owned())
    })
}
