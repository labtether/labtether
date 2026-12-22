//! HTTP handlers for `/api/v2` compatibility and security-posture routes.

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use labtether_client_core::endpoints::{AuditEventSummary, ServiceSummary, TopologyEdgeSummary};
use labtether_client_core::hub_records::EdgeRecord;
use labtether_hub_db::unix_now;

use crate::access;
use crate::audit_log::AuditEntry;
use crate::routes_auth::AuthKind;
use crate::topology_edges::Edge;

use super::validation::{
    check_opt, check_text, parse_optional_id, query_param, validate_optional_http_url,
};
use super::{
    ApiError, DEFAULT_AUDIT_LIMIT, MAX_AUDIT_LIMIT, MAX_FIELD_LEN, MAX_ID_LEN, MAX_NAME_LEN,
    MAX_TARGET_LEN, SecurityPostureResponse, V2CompatState, read_json_body, require_bearer,
    upsert_item,
};

pub(super) async fn list_edges(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<Vec<EdgeRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let edges = state.edges.list();
    Ok(Json(edges.into_iter().map(edge_record).collect()))
}

fn edge_record(edge: Edge) -> EdgeRecord {
    EdgeRecord {
        summary: TopologyEdgeSummary {
            id: edge.id,
            source_asset_id: edge.source_asset_id,
            target_asset_id: edge.target_asset_id,
            relationship_type: edge.relation.to_owned(),
            criticality: edge.criticality,
            origin: edge.origin,
        },
        label: edge.label,
    }
}

pub(super) async fn upsert_edge(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<EdgeRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: TopologyEdgeSummary = read_json_body(body).await?;
    let explicit_id = parse_optional_id(&req.id)?;
    let source = check_text(&req.source_asset_id, "source_asset_id", MAX_ID_LEN, true)?;
    let target = check_text(&req.target_asset_id, "target_asset_id", MAX_ID_LEN, true)?;
    if source == target {
        return Err(ApiError::bad_request(
            "source_asset_id and target_asset_id must differ",
        ));
    }
    let relation = check_text(
        &req.relationship_type,
        "relationship_type",
        MAX_FIELD_LEN,
        true,
    )?;
    let mut edge = Edge::new(source, target, &relation);
    edge.criticality = check_text(&req.criticality, "criticality", MAX_FIELD_LEN, false)?;
    edge.origin = check_text(&req.origin, "origin", MAX_FIELD_LEN, false)?;
    if let Some(id) = explicit_id {
        edge.id = id;
    }
    state
        .edges
        .save(edge.clone())
        .await
        .map_err(ApiError::internal)?;
    Ok((StatusCode::CREATED, Json(edge_record(edge))))
}

pub(super) async fn list_web_services(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ServiceSummary>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.web_services()))
}

pub(super) async fn upsert_web_service(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ServiceSummary>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: ServiceSummary = read_json_body(body).await?;
    let explicit_id = parse_optional_id(&req.id)?;
    let name = check_text(&req.name, "name", MAX_NAME_LEN, true)?;
    let category = check_text(&req.category, "category", MAX_FIELD_LEN, true)?;
    let status = check_text(&req.status, "status", MAX_FIELD_LEN, true)?;
    let host_asset_id = check_text(&req.host_asset_id, "host_asset_id", MAX_ID_LEN, true)?;
    let url = validate_optional_http_url(&req.url)?;

    let (status, Json(record)) = state.write_records(|r| {
        let id = explicit_id.unwrap_or_else(|| r.next_id("svc"));
        let record = ServiceSummary {
            id: id.clone(),
            name,
            category,
            status,
            host_asset_id,
            url,
        };
        upsert_item(&mut r.web_services, record, |item| item.id == id)
    })?;
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_web_service(pg, &record).await?;
    }
    Ok((status, Json(record)))
}

pub(super) async fn list_audit_events(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<Vec<AuditEventSummary>>, ApiError> {
    require_bearer(&state, &headers)?;
    let limit = match query_param(uri.query().unwrap_or_default(), "limit")? {
        None => DEFAULT_AUDIT_LIMIT,
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| ApiError::bad_request("limit must be a non-negative integer"))?
            .clamp(1, MAX_AUDIT_LIMIT),
    };
    let entries = state.audit.latest(limit);
    Ok(Json(entries.into_iter().map(audit_summary).collect()))
}

pub(super) async fn append_audit_event(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<AuditEventSummary>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: AuditEventSummary = read_json_body(body).await?;
    let explicit_id = parse_optional_id(&req.id)?;
    let kind = check_text(&req.kind, "type", MAX_NAME_LEN, true)?;
    let actor_id = check_opt(&req.actor_id, "actor_id", MAX_ID_LEN)?;
    let target = check_opt(&req.target, "target", MAX_TARGET_LEN)?;
    let decision = check_opt(&req.decision, "decision", MAX_FIELD_LEN)?;
    if req.timestamp_unix < 0 {
        return Err(ApiError::bad_request("timestamp_unix must be non-negative"));
    }
    let timestamp_unix = if req.timestamp_unix == 0 {
        unix_now()
    } else {
        req.timestamp_unix
    };

    // Only the Hub API token may name someone else as the actor.
    let caller = access::current().filter(|caller| caller.kind != AuthKind::ApiToken);
    let actor = caller
        .map(|caller| caller.name)
        .or(actor_id)
        .unwrap_or_else(|| access::HUB_TOKEN_NAME.to_owned());
    let entry = state
        .audit
        .append(AuditEntry {
            id: explicit_id.unwrap_or_default(),
            action: kind,
            actor,
            target: target.unwrap_or_default(),
            outcome: decision.unwrap_or_else(|| "allowed".to_owned()),
            detail: String::new(),
            created_unix: timestamp_unix,
        })
        .await
        .map_err(|err| ApiError::internal(format!("persist audit event: {err}")))?;
    Ok((StatusCode::CREATED, Json(audit_summary(entry))))
}

fn audit_summary(entry: AuditEntry) -> AuditEventSummary {
    AuditEventSummary {
        id: entry.id,
        kind: entry.action,
        actor_id: Some(entry.actor),
        target: (!entry.target.is_empty()).then_some(entry.target),
        decision: Some(entry.outcome),
        summary: (!entry.detail.is_empty()).then_some(entry.detail),
        timestamp_unix: entry.created_unix,
    }
}

pub(super) async fn get_security_posture(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<SecurityPostureResponse>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.security_posture()))
}
