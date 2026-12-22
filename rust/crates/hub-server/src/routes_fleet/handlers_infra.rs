//! Fleet API handlers for groups, maintenance windows, topology, and services.

use std::collections::BTreeSet;
use std::sync::PoisonError;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_db::unix_now;

use crate::access;
use crate::topology_edges::Edge;

use super::group_edit::{GroupAnswer, not_saved};
use super::models::{
    CreateGroupRequest, CreateServiceRequest, CreateTopologyEdgeRequest, GroupMaintenanceRequest,
    GroupRecord, MAX_DESC_LEN, MAX_GROUP_ASSETS, MAX_ID_LEN, MAX_NAME_LEN, MAX_REL_LEN,
    MAX_SCOPE_LEN, MaintenanceWindowRecord, ServiceRecord, TopologyEdge, TopologySnapshot,
};
use super::validation::{
    normalize_unique_list, optional_trimmed, require_trimmed, validate_service_state,
    validate_token,
};
use super::{ApiError, FleetApiState, MAX_REQUEST_BYTES, read_json_body, require_bearer};

pub(super) async fn list_groups(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<GroupAnswer>>, ApiError> {
    require_bearer(&state, &headers)?;
    let guard = state
        .data
        .read()
        .map_err(|_| ApiError::internal("fleet state lock failed"))?;
    let groups = guard.groups.values().cloned();
    Ok(Json(groups.map(GroupAnswer::from).collect()))
}

pub(super) async fn create_group(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<GroupAnswer>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateGroupRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let name =
        require_trimmed(&req.name, "group name", MAX_NAME_LEN).map_err(ApiError::bad_request)?;
    let description = optional_trimmed(&req.description, "description", MAX_DESC_LEN)
        .map_err(ApiError::bad_request)?;
    let asset_ids = normalize_unique_list(
        &req.asset_ids,
        "asset_ids",
        MAX_GROUP_ASSETS,
        MAX_ID_LEN,
        true,
    )
    .map_err(ApiError::bad_request)?;

    let _one_at_a_time = state.group_changes.lock().await;
    let (id, asset_ids) = state.new_group(&name, asset_ids).await?;
    let slug = slugify_ascii(&name);
    let node_count = asset_ids.len() as u32;
    let created_unix = unix_now();
    let record = {
        let mut guard = state
            .data
            .write()
            .map_err(|_| ApiError::internal("fleet state lock failed"))?;
        let record = GroupRecord {
            id: id.clone(),
            name,
            slug,
            description,
            asset_ids,
            node_count,
            maintenance_windows: Vec::new(),
            created_unix,
            updated_unix: created_unix,
        };
        guard.groups.insert(id, record.clone());
        record
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_group(pg, &record).await?;
    }
    if let Some(live) = &state.live_groups {
        super::pg_sync::add_live_group(live, &record);
    }
    let audit = &state.audit;
    audit
        .record("group.create", &record.id, "succeeded", &record.name)
        .await;
    Ok((StatusCode::CREATED, Json(record.into())))
}

pub(super) fn slugify_ascii(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    let mut prev_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "group".to_owned()
    } else {
        slug
    }
}

pub(super) async fn add_group_maintenance(
    State(state): State<FleetApiState>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<MaintenanceWindowRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: GroupMaintenanceRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let name = require_trimmed(&req.name, "maintenance window name", MAX_NAME_LEN)
        .map_err(ApiError::bad_request)?;
    if req.start_unix < 0 || req.end_unix <= req.start_unix {
        return Err(ApiError::bad_request(
            "end_unix must be greater than a non-negative start_unix",
        ));
    }

    let _not_deleted_meanwhile = state.group_changes.lock().await;
    let window = {
        let mut guard = state
            .data
            .write()
            .map_err(|_| ApiError::internal("fleet state lock failed"))?;
        if !guard.groups.contains_key(&group_id) {
            return Err(ApiError::not_found(format!("group '{group_id}' not found")));
        }
        let now = unix_now();
        let id = guard.next_prefixed_id("mw");
        let window = MaintenanceWindowRecord {
            id,
            group_id: group_id.clone(),
            name,
            start_unix: req.start_unix,
            end_unix: req.end_unix,
            suppress_alerts: req.suppress_alerts,
            block_actions: req.block_actions,
            block_updates: req.block_updates,
            created_unix: now,
        };
        if let Some(group) = guard.groups.get_mut(&group_id) {
            group.maintenance_windows.push(window.clone());
            group.updated_unix = now;
        }
        window
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_maintenance(pg, &window).await?;
    }
    if let Some(live) = &state.live_groups {
        super::pg_sync::add_live_window(live, &window);
    }
    let audit = &state.audit;
    audit
        .record("maintenance.start", &group_id, "succeeded", &window.name)
        .await;
    Ok((StatusCode::CREATED, Json(window)))
}

pub(super) async fn end_group_maintenance(
    State(state): State<FleetApiState>,
    Path((group_id, window_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let name = state.read(|data| {
        let mut windows = data.groups.get(&group_id)?.maintenance_windows.iter();
        let window = windows.find(|window| window.id == window_id)?;
        Some(window.name.clone())
    });
    let Some(name) = name else {
        return Err(ApiError::not_found(
            "This maintenance window no longer exists.",
        ));
    };
    if let Some(pg) = &state.pg {
        pg.groups
            .cancel_maintenance_window(&window_id)
            .await
            .map_err(|err| ApiError::internal(format!("end maintenance window: {err}")))?;
    }
    state.write(|data| {
        if let Some(group) = data.groups.get_mut(&group_id) {
            group.maintenance_windows.retain(|w| w.id != window_id);
            group.updated_unix = unix_now();
        }
    });
    if let Some(live) = &state.live_groups {
        let live = live.read().unwrap_or_else(PoisonError::into_inner);
        // It is already gone when somebody ended it at the same moment.
        let _ = live.cancel_maintenance_window(&window_id);
    }
    let audit = &state.audit;
    audit
        .record("maintenance.end", &group_id, "succeeded", &name)
        .await;
    Ok(StatusCode::NO_CONTENT)
}

fn topology_edge(edge: Edge) -> TopologyEdge {
    TopologyEdge {
        id: edge.id,
        source_asset_id: edge.source_asset_id,
        target_asset_id: edge.target_asset_id,
        relationship_type: edge.relation.to_owned(),
        label: edge.label,
        created_unix: edge.created_unix,
    }
}

pub(super) async fn get_topology(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<TopologySnapshot>, ApiError> {
    require_bearer(&state, &headers)?;
    let edges = state.edges.list();
    let mut nodes = BTreeSet::new();
    for edge in &edges {
        nodes.insert(edge.source_asset_id.clone());
        nodes.insert(edge.target_asset_id.clone());
    }
    if let Some(store) = &state.store {
        let assets = store
            .list_assets()
            .await
            .map_err(|err| ApiError::internal(err.to_string()))?;
        for asset in assets {
            nodes.insert(asset.asset_id);
        }
    }
    Ok(Json(TopologySnapshot {
        nodes: nodes.into_iter().collect(),
        edges: edges.into_iter().map(topology_edge).collect(),
    }))
}

pub(super) async fn create_topology_edge(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<TopologyEdge>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateTopologyEdgeRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let source = require_trimmed(&req.source_asset_id, "source_asset_id", MAX_ID_LEN)
        .map_err(ApiError::bad_request)?;
    let target = require_trimmed(&req.target_asset_id, "target_asset_id", MAX_ID_LEN)
        .map_err(ApiError::bad_request)?;
    if source == target {
        return Err(ApiError::bad_request(
            "source_asset_id and target_asset_id must differ",
        ));
    }
    let relationship_type = validate_token(
        &req.relationship_type,
        "relationship_type",
        MAX_REL_LEN,
        false,
    )
    .map_err(ApiError::bad_request)?;
    let label =
        optional_trimmed(&req.label, "label", MAX_NAME_LEN).map_err(ApiError::bad_request)?;

    let mut edge = Edge::new(source, target, &relationship_type);
    if !label.is_empty() {
        edge.label = label;
    }
    if state.edges.contains(&edge) {
        return Err(ApiError::conflict("This connection already exists."));
    }
    state
        .edges
        .save(edge.clone())
        .await
        .map_err(ApiError::internal)?;
    Ok((StatusCode::CREATED, Json(topology_edge(edge))))
}

pub(super) async fn delete_topology_edge(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    let work = tokio::spawn(async move {
        let removed = state.edges.remove(&id).await.map_err(not_saved)?;
        let edge =
            removed.ok_or_else(|| ApiError::not_found("This connection no longer exists."))?;
        let what = format!(
            "{} {} {}",
            edge.source_asset_id, edge.relation, edge.target_asset_id
        );
        let audit = &state.audit;
        audit
            .record_for(&actor, "topology.edge.delete", &id, "succeeded", &what)
            .await;
        Ok(StatusCode::NO_CONTENT)
    });
    work.await.map_err(|_| not_saved("task stopped"))?
}

pub(super) async fn list_services(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ServiceRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let guard = state
        .data
        .read()
        .map_err(|_| ApiError::internal("fleet state lock failed"))?;
    Ok(Json(guard.services.clone()))
}

pub(super) async fn create_service(
    State(state): State<FleetApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ServiceRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: CreateServiceRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let asset_id =
        require_trimmed(&req.asset_id, "asset_id", MAX_ID_LEN).map_err(ApiError::bad_request)?;
    let name =
        require_trimmed(&req.name, "service name", MAX_NAME_LEN).map_err(ApiError::bad_request)?;
    let state_name = validate_service_state(&req.state).map_err(ApiError::bad_request)?;
    let protocol = if req.protocol.trim().is_empty() {
        String::new()
    } else {
        validate_token(&req.protocol, "protocol", MAX_SCOPE_LEN, false)
            .map_err(ApiError::bad_request)?
    };
    if req.port == Some(0) {
        return Err(ApiError::bad_request("port must be between 1 and 65535"));
    }

    let record = {
        let mut guard = state
            .data
            .write()
            .map_err(|_| ApiError::internal("fleet state lock failed"))?;
        let record = ServiceRecord {
            id: guard.next_prefixed_id("svc"),
            asset_id,
            name,
            state: state_name,
            protocol,
            port: req.port,
            created_unix: unix_now(),
        };
        guard.services.push(record.clone());
        record
    };
    if let Some(pg) = &state.pg {
        let asset_exists = match &state.store {
            Some(store) => store
                .list_assets()
                .await
                .map(|list| list.iter().any(|a| a.asset_id == record.asset_id))
                .unwrap_or(false),
            None => false,
        };
        super::pg_sync::persist_service(pg, &record, asset_exists).await?;
    }
    Ok((StatusCode::CREATED, Json(record)))
}
