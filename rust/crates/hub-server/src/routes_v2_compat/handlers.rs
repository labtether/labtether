//! HTTP handlers for `/api/v2` compatibility and security-posture routes.

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use labtether_client_core::endpoints::{
    AuditEventSummary, ContainerSummary, HealthCheckSummary, ServiceSummary, TopologyEdgeSummary,
};
use labtether_hub_db::unix_now;

use super::validation::{
    check_opt, check_text, normalize_ports, parse_optional_id, query_param, reject_ws_or_ctrl,
    validate_optional_http_url,
};
use super::{
    ApiError, DEFAULT_AUDIT_LIMIT, MAX_AUDIT_LIMIT, MAX_FIELD_LEN, MAX_ID_LEN, MAX_NAME_LEN,
    MAX_RECORDS, MAX_TARGET_LEN, MAX_URL_LEN, SecurityPostureResponse, V2CompatState,
    read_json_body, require_bearer, upsert_item,
};

pub(super) async fn list_edges(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<Vec<TopologyEdgeSummary>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.edges()))
}

pub(super) async fn upsert_edge(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<TopologyEdgeSummary>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: TopologyEdgeSummary = read_json_body(body).await?;
    let explicit_id = parse_optional_id(&req.id)?;
    let source_asset_id = check_text(&req.source_asset_id, "source_asset_id", MAX_ID_LEN, true)?;
    let target_asset_id = check_text(&req.target_asset_id, "target_asset_id", MAX_ID_LEN, true)?;
    if source_asset_id == target_asset_id {
        return Err(ApiError::bad_request(
            "source_asset_id and target_asset_id must differ",
        ));
    }
    let relationship_type = check_text(
        &req.relationship_type,
        "relationship_type",
        MAX_FIELD_LEN,
        true,
    )?;
    let criticality = check_text(&req.criticality, "criticality", MAX_FIELD_LEN, false)?;
    let origin = check_text(&req.origin, "origin", MAX_FIELD_LEN, false)?;

    let (status, Json(record)) = state.write_records(|r| {
        let id = explicit_id.unwrap_or_else(|| r.next_id("edge"));
        let record = TopologyEdgeSummary {
            id: id.clone(),
            source_asset_id,
            target_asset_id,
            relationship_type,
            criticality,
            origin,
        };
        upsert_item(&mut r.edges, record, |item| item.id == id)
    })?;
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_edge(pg, &record).await?;
    }
    Ok((status, Json(record)))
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

pub(super) async fn list_containers(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<Vec<ContainerSummary>>, ApiError> {
    require_bearer(&state, &headers)?;
    let query = uri.query().unwrap_or_default();
    let host_id = query_param(query, "host_id")?;
    let running_only = match query_param(query, "running_only")?
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        None => false,
        Some("true" | "1") => true,
        Some("false" | "0") => false,
        Some(_) => return Err(ApiError::bad_request("running_only must be true or false")),
    };
    let items = state.read_records(|r| {
        r.containers
            .iter()
            .filter(|c| host_id.as_deref().is_none_or(|id| c.host_asset_id == id))
            .filter(|c| !running_only || c.state.eq_ignore_ascii_case("running"))
            .cloned()
            .collect()
    });
    Ok(Json(items))
}

pub(super) async fn upsert_container(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ContainerSummary>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: ContainerSummary = read_json_body(body).await?;
    let explicit_id = parse_optional_id(&req.id)?;
    let host_asset_id = check_text(&req.host_asset_id, "host_asset_id", MAX_ID_LEN, true)?;
    let name = check_text(&req.name, "name", MAX_NAME_LEN, true)?;
    let image = check_text(&req.image, "image", MAX_URL_LEN, true)?;
    let ctr_state = check_text(&req.state, "state", MAX_FIELD_LEN, true)?;
    let status = check_text(&req.status, "status", MAX_NAME_LEN, false)?;
    let ports = normalize_ports(&req.ports)?;

    state.write_records(|r| {
        let id = explicit_id.unwrap_or_else(|| r.next_id("ctr"));
        let record = ContainerSummary {
            id: id.clone(),
            host_asset_id,
            name,
            image,
            state: ctr_state,
            status,
            ports,
        };
        upsert_item(&mut r.containers, record, |item| item.id == id)
    })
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
    let items = state.read_records(|r| r.audit_events.iter().rev().take(limit).cloned().collect());
    Ok(Json(items))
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

    let record = state.write_records(|r| {
        let id = explicit_id.unwrap_or_else(|| r.next_id("audit"));
        let ev = AuditEventSummary {
            id,
            kind,
            actor_id,
            target,
            decision,
            timestamp_unix,
        };
        if r.audit_events.len() >= MAX_RECORDS {
            r.audit_events.remove(0);
        }
        r.audit_events.push(ev.clone());
        ev
    });
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_audit_event(pg, &record).await?;
    }
    Ok((StatusCode::CREATED, Json(record)))
}

pub(super) async fn list_synthetic_checks(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<Vec<HealthCheckSummary>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.synthetic_checks()))
}

pub(super) async fn upsert_synthetic_check(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<HealthCheckSummary>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: HealthCheckSummary = read_json_body(body).await?;
    let explicit_id = parse_optional_id(&req.id)?;
    let name = check_text(&req.name, "name", MAX_NAME_LEN, true)?;
    let check_type = check_text(&req.check_type, "check_type", MAX_FIELD_LEN, true)?;
    let target = check_text(&req.target, "target", MAX_URL_LEN, true)?;
    reject_ws_or_ctrl(&target, "target")?;
    if req.interval_seconds == 0 {
        return Err(ApiError::bad_request(
            "interval_seconds must be greater than zero",
        ));
    }
    if req.last_run_unix.is_some_and(|ts| ts < 0) {
        return Err(ApiError::bad_request("last_run_unix must be non-negative"));
    }
    let last_status = check_opt(&req.last_status, "last_status", MAX_FIELD_LEN)?;

    let (status, Json(record)) = state.write_records(|r| {
        let id = explicit_id.unwrap_or_else(|| r.next_id("chk"));
        let record = HealthCheckSummary {
            id: id.clone(),
            name,
            check_type,
            target,
            interval_seconds: req.interval_seconds,
            enabled: req.enabled,
            last_status,
            last_run_unix: req.last_run_unix,
        };
        upsert_item(&mut r.synthetic_checks, record, |item| item.id == id)
    })?;
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_synthetic_check(pg, &record).await?;
    }
    Ok((status, Json(record)))
}

pub(super) async fn get_security_posture(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<SecurityPostureResponse>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.security_posture()))
}
