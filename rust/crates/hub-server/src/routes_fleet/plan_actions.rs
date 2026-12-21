//! Handlers for individual `/api/v2/updates/plans/{id}` inspection, approval, execution,
//! cancellation, and deletion.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use serde_json::{Value, json};

use super::models::UpdatePlanRecord;
use super::pg_sync::persist_update_plan;
use super::{ApiError, FleetApiState, require_bearer};

pub(super) async fn get_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let guard = state
        .data
        .read()
        .map_err(|_| ApiError::internal("fleet state lock failed"))?;
    let plan = guard
        .update_plans
        .iter()
        .find(|p| p.id == plan_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found(format!("update plan '{plan_id}' not found")))?;
    Ok(Json(plan))
}

pub(super) async fn delete_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_bearer(&state, &headers)?;
    {
        let mut guard = state
            .data
            .write()
            .map_err(|_| ApiError::internal("fleet state lock failed"))?;
        let Some(pos) = guard.update_plans.iter().position(|p| p.id == plan_id) else {
            return Err(ApiError::not_found(format!(
                "update plan '{plan_id}' not found"
            )));
        };
        if guard.update_plans[pos].status == "running" {
            return Err(ApiError::conflict("cannot delete a running update plan"));
        }
        guard.update_plans.remove(pos);
    }
    if let Some(pg) = &state.pg {
        let _ = pg.telemetry_ops.delete_update_plan(&plan_id).await;
    }
    Ok(Json(json!({
        "data": { "deleted": true, "plan_id": plan_id }
    })))
}

pub(super) async fn approve_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    transition_update_plan(&state, &plan_id, &headers, "approved").await
}

pub(super) async fn execute_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    transition_update_plan(&state, &plan_id, &headers, "running").await
}

pub(super) async fn cancel_update_plan(
    State(state): State<FleetApiState>,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    transition_update_plan(&state, &plan_id, &headers, "cancelled").await
}

async fn transition_update_plan(
    state: &FleetApiState,
    plan_id: &str,
    headers: &HeaderMap,
    next_status: &str,
) -> Result<Json<UpdatePlanRecord>, ApiError> {
    require_bearer(state, headers)?;
    let updated = {
        let mut guard = state
            .data
            .write()
            .map_err(|_| ApiError::internal("fleet state lock failed"))?;
        let plan = guard
            .update_plans
            .iter_mut()
            .find(|p| p.id == plan_id)
            .ok_or_else(|| ApiError::not_found(format!("update plan '{plan_id}' not found")))?;
        if matches!(plan.status.as_str(), "cancelled" | "succeeded" | "failed") {
            return Err(ApiError::conflict(format!(
                "update plan '{plan_id}' is already {}",
                plan.status
            )));
        }
        plan.status = next_status.to_owned();
        plan.clone()
    };
    if let Some(pg) = &state.pg {
        persist_update_plan(pg, &updated).await?;
    }
    Ok(Json(updated))
}
