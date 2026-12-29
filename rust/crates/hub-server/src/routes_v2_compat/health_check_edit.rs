//! Health checks: list, add, change, turn on and off, and delete.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::endpoints::HealthCheckSummary;
use labtether_client_core::hub_records::HealthCheckRecord;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::access;
use crate::edits::{Editable, changed, changes, finish, not_saved, renamed, required};
use crate::routes_fleet::validate_http_url;

use super::health_checks::record;
use super::pg_sync::persist_synthetic_check;
use super::validation::{check_opt, parse_optional_id};
use super::{
    ApiError, MAX_FIELD_LEN, MAX_NAME_LEN, MAX_TARGET_LEN, V2CompatState, read_json_body,
    require_bearer, upsert_item,
};

const NOT_FOUND: &str = "This health check no longer exists.";
const LONGEST_INTERVAL_SECS: u32 = 24 * 60 * 60;
const SUCCEEDED: &str = "succeeded";

impl Editable for HealthCheckSummary {
    fn fields(&self) -> Value {
        json!([
            self.name,
            self.check_type,
            self.target,
            self.interval_seconds,
            self.enabled
        ])
    }
}

/// Body of `PATCH /api/v2/synthetic-checks/{id}`. A field that is left out stays as it is.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct EditHealthCheckRequest {
    version: String,
    name: Option<String>,
    check_type: Option<String>,
    target: Option<String>,
    interval_seconds: Option<u32>,
    enabled: Option<bool>,
}

pub(super) async fn list_synthetic_checks(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<Vec<HealthCheckRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.health_checks()))
}

/// Adds a check, or replaces the one with the id in the body.
pub(super) async fn upsert_synthetic_check(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<HealthCheckRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: HealthCheckSummary = read_json_body(body).await?;
    let id = parse_optional_id(&req.id)?;
    if req.last_run_unix.is_some_and(|ts| ts < 0) {
        return Err(ApiError::bad_request("last_run_unix must be non-negative"));
    }
    let last_status = check_opt(&req.last_status, "last_status", MAX_FIELD_LEN)?;
    let check = checked(HealthCheckSummary { last_status, ..req })?;
    let actor = access::actor();
    let saved = finish(async move {
        let _one_at_a_time = state.changes.lock().await;
        let id = id.unwrap_or_else(|| state.write_records(|r| r.next_id("chk")));
        let check = HealthCheckSummary { id, ..check };
        let saved = state.save_check(check).await?;
        let (audit, check) = (&state.audit, &saved.summary);
        let detail = format!("{}: {}", check.name, check.target);
        audit
            .record_for(&actor, "check.create", &check.id, SUCCEEDED, &detail)
            .await;
        Ok(saved)
    });
    Ok((StatusCode::CREATED, Json(saved.await?)))
}

pub(super) async fn update_health_check(
    State(state): State<V2CompatState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<HealthCheckRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: EditHealthCheckRequest = read_json_body(body).await?;
    let actor = access::actor();
    let saved = finish(async move { state.edit_check(&id, req, true, &actor).await });
    Ok(Json(saved.await?))
}

pub(super) async fn enable_health_check(
    state: State<V2CompatState>,
    id: Path<String>,
    headers: HeaderMap,
) -> Result<Json<HealthCheckRecord>, ApiError> {
    set_enabled(state, id, headers, true).await
}

pub(super) async fn disable_health_check(
    state: State<V2CompatState>,
    id: Path<String>,
    headers: HeaderMap,
) -> Result<Json<HealthCheckRecord>, ApiError> {
    set_enabled(state, id, headers, false).await
}

async fn set_enabled(
    State(state): State<V2CompatState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    enabled: bool,
) -> Result<Json<HealthCheckRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let req = EditHealthCheckRequest {
        enabled: Some(enabled),
        ..EditHealthCheckRequest::default()
    };
    let actor = access::actor();
    let saved = finish(async move { state.edit_check(&id, req, false, &actor).await });
    Ok(Json(saved.await?))
}

pub(super) async fn delete_health_check(
    State(state): State<V2CompatState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    let work = finish(async move {
        let _one_at_a_time = state.changes.lock().await;
        let check = state.check(&id)?;
        if let Some(pg) = &state.pg {
            let deleted = pg.telemetry_ops.delete_synthetic_check(&id).await;
            deleted.map_err(not_saved)?;
        }
        state.clear_check_alert(&id, true);
        state.write_records(|r| {
            r.synthetic_checks.retain(|known| known.id != id);
            r.check_results.remove(&id);
        });
        let (audit, name) = (&state.audit, &check.name);
        audit
            .record_for(&actor, "check.delete", &id, SUCCEEDED, name)
            .await;
        Ok(())
    });
    work.await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Checks what a person entered.
fn checked(mut check: HealthCheckSummary) -> Result<HealthCheckSummary, ApiError> {
    let refuse = |field, why: String| Err(ApiError::bad_request(why).at(field));
    check.name = required(&check.name, "name", "a name", MAX_NAME_LEN)?;
    check.check_type = check.check_type.trim().to_ascii_lowercase();
    check.target = match check.check_type.as_str() {
        "http" | "https" => validate_http_url(&check.target)
            .map_err(|why| ApiError::bad_request(why).at("target"))?,
        "tcp" => tcp_address(&check.target)?,
        _ => return refuse("check_type", "Choose HTTP or TCP.".to_owned()),
    };
    if !(1..=LONGEST_INTERVAL_SECS).contains(&check.interval_seconds) {
        let why = "Enter a time from 1 second to 24 hours.".to_owned();
        return refuse("interval_seconds", why);
    }
    Ok(check)
}

/// Reads an address such as `nas01:22` or `[2001:db8::1]:22`.
fn tcp_address(address: &str) -> Result<String, ApiError> {
    let address = required(address, "target", "a host and port", MAX_TARGET_LEN)?;
    let address = address.strip_prefix("tcp://").unwrap_or(&address);
    let wrong = || {
        let why = "Enter a host and port, for example nas01:22.";
        ApiError::bad_request(why).at("target")
    };
    let (host, port) = address.rsplit_once(':').ok_or_else(wrong)?;
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'));
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    let host_ok = match bare {
        Some(address) => address.parse::<std::net::Ipv6Addr>().is_ok(),
        None => !host.is_empty() && host.chars().all(allowed),
    };
    if !host_ok || port.parse::<u16>().map_or(true, |port| port == 0) {
        return Err(wrong());
    }
    Ok(address.to_owned())
}

impl V2CompatState {
    fn check(&self, id: &str) -> Result<HealthCheckSummary, ApiError> {
        let known = self.read_records(|r| {
            let known = r.synthetic_checks.iter().find(|check| check.id == id);
            known.cloned()
        });
        known.ok_or_else(|| ApiError::not_found(NOT_FOUND))
    }

    /// Saves a check. Results about another target are forgotten.
    async fn save_check(&self, check: HealthCheckSummary) -> Result<HealthCheckRecord, ApiError> {
        let known = self.check(&check.id).ok();
        let same = |known: &HealthCheckSummary| {
            known.target == check.target && known.check_type == check.check_type
        };
        let forget = known.as_ref().is_some_and(|known| !same(known));
        if let Some(pg) = &self.pg {
            persist_synthetic_check(pg, &check).await?;
            if forget {
                let forgotten = pg.telemetry_ops.forget_synthetic_results(&check.id).await;
                forgotten.map_err(not_saved)?;
            }
        }
        let disabled_now = !check.enabled;
        let check_id = check.id.clone();
        let saved = self.write_records(|r| {
            if forget {
                r.check_results.remove(&check.id);
            }
            let id = check.id.clone();
            upsert_item(&mut r.synthetic_checks, check, |item| item.id == id).map(
                |(_, Json(check))| {
                    let result = r.check_results.get(&check.id);
                    record(check, result)
                },
            )
        })?;
        if forget || disabled_now {
            self.clear_check_alert(&check_id, false);
        }
        Ok(saved)
    }

    /// `versioned` is `false` for a switch, which needs no version.
    async fn edit_check(
        &self,
        id: &str,
        req: EditHealthCheckRequest,
        versioned: bool,
        actor: &str,
    ) -> Result<HealthCheckRecord, ApiError> {
        let _one_at_a_time = self.changes.lock().await;
        let before = self.check(id)?;
        if versioned {
            before.check_version(&req.version, "health check")?;
        }
        let old = before.clone();
        let target_changed = req.target.as_ref().is_some_and(|t| *t != old.target);
        let after = checked(HealthCheckSummary {
            name: req.name.unwrap_or(old.name),
            check_type: req.check_type.unwrap_or(old.check_type),
            target: req.target.unwrap_or(old.target),
            interval_seconds: req.interval_seconds.unwrap_or(old.interval_seconds),
            enabled: req.enabled.unwrap_or(old.enabled),
            // What an older client stored says nothing about another target.
            last_status: old.last_status.filter(|_| !target_changed),
            last_run_unix: old.last_run_unix.filter(|_| !target_changed),
            id: old.id,
        });
        // A check from an older Hub can always be turned off.
        let after = match after {
            Err(_) if !versioned && req.enabled == Some(false) => HealthCheckSummary {
                enabled: false,
                ..before.clone()
            },
            after => after?,
        };
        let turned = (before.enabled != after.enabled).then(|| {
            let word = if after.enabled { "on" } else { "off" };
            format!("Turned {word}.")
        });
        let what = changes([
            renamed(&before.name, &after.name),
            changed(&before.check_type, &after.check_type, "the kind"),
            changed(&before.target, &after.target, "the address"),
            changed(
                &before.interval_seconds,
                &after.interval_seconds,
                "the interval",
            ),
            turned,
        ]);
        let saved = self.save_check(after).await?;
        if !what.is_empty() {
            let (audit, detail) = (&self.audit, format!("{}: {what}", saved.summary.name));
            audit
                .record_for(actor, "check.update", id, SUCCEEDED, &detail)
                .await;
        }
        Ok(saved)
    }
}
