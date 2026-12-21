//! Docker v1 host/container/stack endpoints and Web Services v1 catalog, categories,
//! overrides, sync, and alt-URL endpoints.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use labtether_hub_db::unix_now;
use serde::{Deserialize, Serialize};

use crate::http_util::{ApiError, read_json_body, read_optional_json_body, require_bearer};
use crate::routes_connectors::ConnectorKind;

use super::{MAX_REQUEST_BYTES, ParityApiState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DockerHostEntry {
    pub id: String,
    pub agent_id: String,
    pub hostname: String,
    pub status: String,
    pub container_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct DockerHostsEnvelope {
    hosts: Vec<DockerHostEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DockerContainerEntry {
    pub id: String,
    pub host_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub ports: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct DockerContainersEnvelope {
    containers: Vec<DockerContainerEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DockerStackRecord {
    pub id: String,
    pub host_id: String,
    pub name: String,
    pub status: String,
    pub service_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct DockerStacksEnvelope {
    stacks: Vec<DockerStackRecord>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct DockerActionBody {
    #[serde(default)]
    action: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct DockerActionEnvelope {
    container_id: String,
    action: String,
    status: String,
    result: DockerActionDetail,
}

#[derive(Debug, Clone, Serialize)]
struct DockerActionDetail {
    status: String,
    message: String,
}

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

pub(super) async fn list_docker_hosts(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
) -> Result<Json<DockerHostsEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let mut hosts: BTreeMap<String, DockerHostEntry> = BTreeMap::new();

    for c in state.connectors.list_configured_connectors() {
        if matches!(c.kind, ConnectorKind::Docker | ConnectorKind::Portainer) {
            hosts.insert(
                c.id.clone(),
                DockerHostEntry {
                    id: c.id.clone(),
                    agent_id: c.id,
                    hostname: c.name,
                    status: "online".to_owned(),
                    container_count: 0,
                },
            );
        }
    }

    if let Ok(assets) = state.store.list_assets().await {
        for asset in assets {
            if asset
                .capabilities
                .iter()
                .any(|cap| cap.eq_ignore_ascii_case("docker"))
            {
                hosts
                    .entry(asset.asset_id.clone())
                    .or_insert_with(|| DockerHostEntry {
                        id: asset.asset_id.clone(),
                        agent_id: asset.asset_id,
                        hostname: asset.name,
                        status: asset.status,
                        container_count: 0,
                    });
            }
        }
    }

    for ctr in state.v2_compat.containers() {
        let entry = hosts
            .entry(ctr.host_asset_id.clone())
            .or_insert_with(|| DockerHostEntry {
                id: ctr.host_asset_id.clone(),
                agent_id: ctr.host_asset_id.clone(),
                hostname: ctr.host_asset_id.clone(),
                status: "online".to_owned(),
                container_count: 0,
            });
        entry.container_count += 1;
    }

    Ok(Json(DockerHostsEnvelope {
        hosts: hosts.into_values().collect(),
    }))
}

pub(super) async fn list_docker_host_containers(
    State(state): State<ParityApiState>,
    Path(host_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<DockerContainersEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let target = host_id.trim();
    let containers = state
        .v2_compat
        .containers()
        .into_iter()
        .filter(|c| c.host_asset_id == target)
        .map(|c| DockerContainerEntry {
            id: c.id,
            host_id: c.host_asset_id,
            name: c.name,
            image: c.image,
            state: c.state,
            status: c.status,
            ports: c.ports,
        })
        .collect();
    Ok(Json(DockerContainersEnvelope { containers }))
}

pub(super) async fn docker_container_lifecycle(
    State(state): State<ParityApiState>,
    Path((container_id, raw_action)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<DockerActionEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let parsed_body: DockerActionBody = read_optional_json_body(body, MAX_REQUEST_BYTES).await?;
    let action_name = if raw_action == "action" {
        parsed_body
            .action
            .as_deref()
            .unwrap_or("")
            .trim()
            .trim_start_matches("container.")
            .to_ascii_lowercase()
    } else {
        raw_action.trim().to_ascii_lowercase()
    };
    let next_state = match action_name.as_str() {
        "start" | "restart" => "running",
        "stop" => "exited",
        _ => {
            return Err(ApiError::bad_request(
                "action must be start, stop, or restart",
            ));
        }
    };

    let mut containers = state.v2_compat.containers();
    let Some(ctr) = containers
        .iter_mut()
        .find(|c| c.id == container_id || c.name == container_id)
    else {
        return Err(ApiError::not_found(format!(
            "container '{container_id}' not found"
        )));
    };
    ctr.state = next_state.to_owned();
    ctr.status = format!("{next_state} ({action_name})");
    let matched_id = ctr.id.clone();
    let matched_name = ctr.name.clone();
    state.v2_compat.set_containers(containers);

    Ok(Json(DockerActionEnvelope {
        container_id: matched_id,
        action: action_name.clone(),
        status: "succeeded".to_owned(),
        result: DockerActionDetail {
            status: "succeeded".to_owned(),
            message: format!("{action_name} completed for {matched_name}"),
        },
    }))
}

pub(super) async fn list_docker_stacks(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
) -> Result<Json<DockerStacksEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let stacks = collect_stacks(&state, None);
    Ok(Json(DockerStacksEnvelope { stacks }))
}

pub(super) async fn list_docker_host_stacks(
    State(state): State<ParityApiState>,
    Path(host_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<DockerStacksEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let stacks = collect_stacks(&state, Some(host_id.trim()));
    Ok(Json(DockerStacksEnvelope { stacks }))
}

fn collect_stacks(state: &ParityApiState, host_filter: Option<&str>) -> Vec<DockerStackRecord> {
    let mut stacks = state.read_records(|r| {
        r.docker_stacks
            .iter()
            .filter(|s| host_filter.is_none_or(|h| s.host_id == h))
            .cloned()
            .collect::<Vec<_>>()
    });
    if stacks.is_empty() {
        let mut by_host: BTreeMap<String, usize> = BTreeMap::new();
        for ctr in state.v2_compat.containers() {
            if host_filter.is_none_or(|h| ctr.host_asset_id == h) {
                *by_host.entry(ctr.host_asset_id).or_insert(0) += 1;
            }
        }
        for (host_id, count) in by_host {
            stacks.push(DockerStackRecord {
                id: format!("stack-{host_id}"),
                host_id: host_id.clone(),
                name: format!("{host_id}-default"),
                status: "running".to_owned(),
                service_count: count,
            });
        }
    }
    stacks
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
