//! Request, response, and metadata types for connector API routes.

use labtether_connector_docker::ContainerAction;
use labtether_connector_proxmox::{GuestKind, ProxmoxGuest};
use serde::{Deserialize, Serialize};

use crate::routes_connectors::errors::ApiError;

const MAX_CONNECTOR_ID_BYTES: usize = 128;

/// Connector type reported in [`ConnectorSummary`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectorKind {
    Proxmox,
    Docker,
    Portainer,
    Truenas,
    Pbs,
    HomeAssistant,
}

/// Non-secret connector metadata returned by `GET /api/v2/connectors`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorSummary {
    pub id: String,
    pub kind: ConnectorKind,
    pub name: String,
    pub base_url: String,
}

/// Proxmox guest entry tagged with its virtualization kind (`qemu` or `lxc`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxmoxGuestSummary {
    pub kind: GuestKind,
    #[serde(flatten)]
    pub guest: ProxmoxGuest,
}

/// Result returned after Docker completes a container lifecycle action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerActionResponse {
    pub connector_id: String,
    pub container_id: String,
    pub action: ContainerAction,
    pub status: String,
}

/// Request body for `POST /api/v2/connectors/probe`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProbeRequest {
    pub url: String,
}

/// JSON error payload returned by connector routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

pub(super) fn normalize_registration(
    id: impl Into<String>,
    name: impl Into<String>,
) -> Result<(String, String), String> {
    let id = id.into();
    if id.is_empty() || id.len() > MAX_CONNECTOR_ID_BYTES {
        return Err("connector id must be between 1 and 128 bytes".to_owned());
    }
    if id.starts_with('.') || id.contains("..") {
        return Err("connector id must not contain path traversal sequences".to_owned());
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err("connector id contains unsupported characters".to_owned());
    }
    let trimmed_name = name.into().trim().to_owned();
    let final_name = if trimmed_name.is_empty() {
        id.clone()
    } else {
        trimmed_name
    };
    Ok((id, final_name))
}

/// Strips query strings, fragments, and embedded URL userinfo before exposing URLs.
pub(super) fn sanitize_summary_url(raw: &str) -> String {
    let without_query_frag = raw.split(['?', '#']).next().unwrap_or(raw);
    let Some((scheme, rest)) = without_query_frag.split_once("://") else {
        return without_query_frag.to_owned();
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    format!("{scheme}://{host_port}{path}")
}

pub(super) fn parse_all_query(query: Option<&str>) -> Result<bool, ApiError> {
    let Some(raw) = query else {
        return Ok(true);
    };
    let mut all = true;
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == "all" {
            all = match value {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => {
                    return Err(ApiError::bad_request(
                        "query parameter 'all' must be true or false",
                    ));
                }
            };
        }
    }
    Ok(all)
}
