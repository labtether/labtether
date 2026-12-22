//! Links between devices: show, add, change and delete.

use std::collections::BTreeSet;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;

use crate::access;
use crate::edits::{finish, not_saved, optional, required};
use crate::topology_edges::Edge;

use super::models::{
    CreateTopologyEdgeRequest, MAX_ID_LEN, MAX_NAME_LEN, MAX_REL_LEN, TopologyEdge,
    TopologySnapshot,
};
use super::runs::SUCCEEDED;
use super::validation::validate_token;
use super::{ApiError, FleetApiState, MAX_REQUEST_BYTES, read_json_body, require_bearer};

const NOT_FOUND: &str = "This connection no longer exists.";

/// Body of `PATCH /api/v2/topology/edges/{id}`. A field that is left out stays as it is.
///
/// The id stands for both devices and the relation, so it is also the version: somebody who
/// changed the link meanwhile gave it another id.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditTopologyEdgeRequest {
    source_asset_id: Option<String>,
    target_asset_id: Option<String>,
    relationship_type: Option<String>,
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
        let assets = store.list_assets().await;
        let assets = assets.map_err(|err| ApiError::internal(err.to_string()))?;
        nodes.extend(assets.into_iter().map(|asset| asset.asset_id));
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
    let label = optional(&req.label, "label", MAX_NAME_LEN)?;
    let mut edge = read_edge(
        &req.source_asset_id,
        &req.target_asset_id,
        &req.relationship_type,
    )?;
    if !label.is_empty() {
        edge.label = label;
    }
    let actor = access::actor();
    let saved = finish(async move {
        let _one_at_a_time = state.group_changes.lock().await;
        let what = state.check_ends(&edge).await?;
        if state.edges.contains(&edge) {
            return Err(already_there());
        }
        state.edges.save(edge.clone()).await.map_err(not_saved)?;
        let audit = &state.audit;
        audit
            .record_for(&actor, "topology.edge.create", &edge.id, SUCCEEDED, &what)
            .await;
        Ok(edge)
    });
    Ok((StatusCode::CREATED, Json(topology_edge(saved.await?))))
}

pub(super) async fn update_topology_edge(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<TopologyEdge>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: EditTopologyEdgeRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let actor = access::actor();
    let saved = finish(async move {
        let _one_at_a_time = state.group_changes.lock().await;
        let known = state.edges.saved().into_iter().find(|edge| edge.id == id);
        let before = known.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        let mut after = read_edge(
            &req.source_asset_id
                .unwrap_or(before.source_asset_id.clone()),
            &req.target_asset_id
                .unwrap_or(before.target_asset_id.clone()),
            req.relationship_type.as_deref().unwrap_or(before.relation),
        )?;
        if after.same_connection(&before) {
            return Ok(before);
        }
        after.criticality.clone_from(&before.criticality);
        after.origin.clone_from(&before.origin);
        let what = state.check_ends(&after).await?;
        let was = state.edge_in_words(&before).await;
        let replaced = state.edges.change(&before, after.clone()).await;
        if !replaced.map_err(not_saved)? {
            return Err(already_there());
        }
        let (audit, detail) = (&state.audit, format!("{what}. Before: {was}"));
        audit
            .record_for(
                &actor,
                "topology.edge.update",
                &after.id,
                SUCCEEDED,
                &detail,
            )
            .await;
        Ok(after)
    });
    Ok(Json(topology_edge(saved.await?)))
}

pub(super) async fn delete_topology_edge(
    State(state): State<FleetApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    let work = finish(async move {
        let _one_at_a_time = state.group_changes.lock().await;
        let removed = state.edges.remove(&id).await.map_err(not_saved)?;
        let edge = removed.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
        let what = state.edge_in_words(&edge).await;
        let audit = &state.audit;
        audit
            .record_for(&actor, "topology.edge.delete", &id, SUCCEEDED, &what)
            .await;
        Ok(())
    });
    work.await?;
    Ok(StatusCode::NO_CONTENT)
}

fn already_there() -> ApiError {
    ApiError::conflict("This connection already exists.").at("target_asset_id")
}

fn read_edge(source: &str, target: &str, relation: &str) -> Result<Edge, ApiError> {
    let source = required(source, "source_asset_id", "a device", MAX_ID_LEN)?;
    let target = required(target, "target_asset_id", "a device", MAX_ID_LEN)?;
    if source == target {
        return Err(ApiError::bad_request("Choose two different devices.").at("target_asset_id"));
    }
    let relation = validate_token(relation, "relationship_type", MAX_REL_LEN, false);
    let relation = relation.map_err(|why| ApiError::bad_request(why).at("relationship_type"))?;
    Ok(Edge::new(source, target, &relation))
}

impl FleetApiState {
    /// Refuses a link to a device that the Hub does not know, and returns the link in words.
    async fn check_ends(&self, edge: &Edge) -> Result<String, ApiError> {
        let devices = self.devices.list().await.map_err(not_saved)?;
        let ends = [
            (&edge.source_asset_id, "source_asset_id"),
            (&edge.target_asset_id, "target_asset_id"),
        ];
        for (id, field) in ends {
            if !devices.iter().any(|device| device.asset_id == *id) {
                let why = format!("There is no device {id} on this Hub.");
                return Err(ApiError::bad_request(why).at(field));
            }
        }
        Ok(self.edge_in_words(edge).await)
    }

    /// Such as "Plex hosted on pve01".
    async fn edge_in_words(&self, edge: &Edge) -> String {
        let devices = self.devices.list().await.unwrap_or_default();
        let name = |id: &str| {
            let device = devices.iter().find(|device| device.asset_id == id);
            let name = device.map(|device| device.name.trim().to_owned());
            name.filter(|name| !name.is_empty())
                .unwrap_or_else(|| id.to_owned())
        };
        format!(
            "{} {} {}",
            name(&edge.source_asset_id),
            edge.relation.replace('_', " "),
            name(&edge.target_asset_id)
        )
    }
}
