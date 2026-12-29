//! iOS device push registration and Live Activities.

use std::fmt;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use labtether_hub_db::unix_now;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::access::{self, HUB_TOKEN_NAME};
use crate::http_util::{ApiError, read_json_body, require_bearer};
use crate::notifications::{SavedPhone, preferences, whole};

use super::live_activities_pg::{delete_live_activity_row, persist_live_activity};
use super::push_relay::is_valid_relay_id;
pub use super::push_relay::{Push, PushRelayForwarder, PushRelayOutcome, PushType};
use super::{MAX_REQUEST_BYTES, ParityApiState};

const OFFICIAL_IOS_BUNDLE_ID: &str = "com.labtether.mobile";
const MAX_TIME_ZONE_BYTES: usize = 64;
const LIVE_ACTIVITY_TTL_SECS: i64 = 12 * 60 * 60;

/// Request body for `POST /api/v1/devices/register`.
#[derive(Clone, Deserialize)]
pub struct DeviceRegisterRequest {
    pub device_id: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub relay_registration_id: Option<String>,
    #[serde(default)]
    pub push_token: Option<String>,
    #[serde(default)]
    pub bundle_id: Option<String>,
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub time_zone: Option<String>,
    /// The notification settings of the app.
    #[serde(flatten)]
    pub settings: Map<String, Value>,
}

/// Response body for `POST /api/v1/devices/register`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRegisterResponse {
    pub registered: bool,
    pub device_id: String,
    pub push_transport: String,
}

/// Request body for `PUT /live-activities/incidents/{id}/activities/{activity_id}`.
#[derive(Clone, Deserialize)]
pub struct LiveActivityRegisterRequest {
    pub device_id: String,
    #[serde(default)]
    pub relay_registration_id: Option<String>,
    #[serde(default)]
    pub push_token: Option<String>,
    #[serde(default)]
    pub bundle_id: Option<String>,
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub show_full_details: bool,
}

/// Response body for `PUT /live-activities/incidents/{id}/activities/{activity_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveActivityRegisterResponse {
    pub registered: bool,
    pub registration_id: String,
    pub activity_id: String,
    pub incident_id: String,
    pub expires_at: String,
    pub push_transport: String,
}

#[derive(Clone)]
pub(super) struct StoredLiveActivity {
    pub(super) registration_id: String,
    pub(super) incident_id: String,
    pub(super) activity_id: String,
    pub(super) device_id: String,
    pub(super) push_transport: String,
    pub(super) relay_registration_id: Option<String>,
    pub(super) owner_user_id: String,
    pub(super) show_full_details: bool,
    pub(super) updated_unix: i64,
    pub(super) expires_unix: i64,
}

impl fmt::Debug for StoredLiveActivity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredLiveActivity")
            .field("registration_id", &self.registration_id)
            .field("incident_id", &self.incident_id)
            .field("activity_id", &self.activity_id)
            .field("device_id", &self.device_id)
            .field("push_transport", &self.push_transport)
            .field("owner_user_id", &self.owner_user_id)
            .field("updated_unix", &self.updated_unix)
            .field("expires_unix", &self.expires_unix)
            .finish_non_exhaustive()
    }
}

impl ParityApiState {
    /// Forwards a Live Activity state update to registered relay activities, pruning `404`/`410`.
    pub async fn forward_live_activity_push(
        &self,
        incident_id: &str,
        payload: &Value,
    ) -> Vec<PushRelayOutcome> {
        let relay = self
            .read_records(|r| r.live_activity_relay_override.clone())
            .or_else(|| self.push_relay.clone());
        let Some(relay) = relay else {
            return Vec::new();
        };
        let now = unix_now();
        let targets: Vec<((String, String), String)> = self.read_records(|r| {
            r.live_activities
                .iter()
                .filter(|((inc, _), item)| inc == incident_id && item.expires_unix > now)
                .filter_map(|(key, item)| {
                    item.relay_registration_id
                        .as_ref()
                        .map(|id| (key.clone(), id.clone()))
                })
                .collect()
        });
        let mut outcomes = Vec::with_capacity(targets.len());
        let mut to_prune = Vec::new();
        for (key, relay_id) in targets {
            let outcome = relay
                .send_push(&Push {
                    registration_id: &relay_id,
                    push_type: PushType::LiveActivity,
                    collapse_id: None,
                    expires_unix: None,
                    payload,
                })
                .await;
            if outcome.unregistered || matches!(outcome.status_code, Some(404 | 410)) {
                to_prune.push(key);
            }
            outcomes.push(outcome);
        }
        if !to_prune.is_empty() {
            for (inc, act) in &to_prune {
                if let Err(err) = delete_live_activity_row(self.pg.as_deref(), inc, act).await {
                    eprintln!(
                        "labtether-hub: could not prune stale live activity ({inc}/{act}): {}",
                        err.message()
                    );
                }
            }
            self.write_records(|r| {
                for key in to_prune {
                    r.live_activities.remove(&key);
                }
            });
        }
        outcomes
    }
}

pub(super) async fn register_device(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<DeviceRegisterResponse>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let req: DeviceRegisterRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let device_id = req.device_id.trim();
    if device_id.is_empty() || device_id.len() > 128 {
        return Err(ApiError::bad_request("device_id is required"));
    }
    let (push_transport, relay_id, _) = validate_push_target(
        req.relay_registration_id.as_deref(),
        req.push_token.as_deref(),
        req.bundle_id.as_deref(),
    )?;
    let relay_id = relay_id.ok_or_else(|| {
        ApiError::bad_request(
            "This Hub has no Apple key, so it sends only through the push service of the app.",
        )
    })?;
    let time_zone = req.time_zone.as_deref().unwrap_or_default().trim();
    if time_zone.len() > MAX_TIME_ZONE_BYTES {
        return Err(ApiError::bad_request("time_zone is too long"));
    }
    let phone = SavedPhone {
        device_id: device_id.to_owned(),
        user_id: caller_id(),
        environment: normalize_environment(req.environment.as_deref())?,
        time_zone: time_zone.to_owned(),
        preferences: preferences(req.settings)?,
        relay_id,
        created_unix: 0,
    };
    let notifications = state.notifications.ok_or_else(no_phones)?;
    let by = access::actor();
    whole(async move { notifications.sign_up(phone, by).await }).await?;

    Ok(Json(DeviceRegisterResponse {
        registered: true,
        device_id: device_id.to_owned(),
        push_transport: push_transport.to_owned(),
    }))
}

fn caller_id() -> String {
    access::current().map_or_else(|| HUB_TOKEN_NAME.to_owned(), |caller| caller.id)
}

fn no_phones() -> ApiError {
    ApiError::unavailable("This Hub does not send to iPhones.")
}

/// Removes a phone. Only an admin removes the phone of somebody else.
pub(super) async fn deregister_device(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let device_id = query_param(uri.query().unwrap_or_default(), "device_id")
        .ok_or_else(|| ApiError::bad_request("device_id query parameter is required"))?;
    let notifications = state.notifications.ok_or_else(no_phones)?;
    if let Some(owner) = notifications.owner_of(&device_id) {
        if owner != caller_id() {
            access::require("users:write")?;
        }
        let by = access::actor();
        whole(async move { notifications.sign_out(&device_id, &by).await }).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn register_live_activity(
    State(state): State<ParityApiState>,
    Path((incident_id, activity_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<LiveActivityRegisterResponse>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let incident_id = incident_id.trim();
    let activity_id = activity_id.trim();
    if incident_id.is_empty() || activity_id.is_empty() {
        return Err(ApiError::bad_request(
            "incident_id and activity_id are required",
        ));
    }
    let req: LiveActivityRegisterRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let device_id = req.device_id.trim();
    if device_id.is_empty() || device_id.len() > 128 {
        return Err(ApiError::bad_request("device_id is required"));
    }
    let (push_transport, relay_id, _direct_token) = validate_push_target(
        req.relay_registration_id.as_deref(),
        req.push_token.as_deref(),
        req.bundle_id.as_deref(),
    )?;
    let _ = normalize_environment(req.environment.as_deref())?;

    let now = unix_now();
    let expires_unix = now.saturating_add(LIVE_ACTIVITY_TTL_SECS);
    let key = (incident_id.to_owned(), activity_id.to_owned());
    let owner_user_id = caller_id();
    let existing = state.read_records(|r| r.live_activities.get(&key).cloned());
    if let Some(prev) = &existing
        && prev.owner_user_id != owner_user_id
    {
        access::require("users:write")?;
    }
    let registration_id = match existing {
        Some(prev) => prev.registration_id,
        None => state.write_records(|r| r.next_id("lat")),
    };
    let stored = StoredLiveActivity {
        registration_id: registration_id.clone(),
        incident_id: incident_id.to_owned(),
        activity_id: activity_id.to_owned(),
        device_id: device_id.to_owned(),
        push_transport: push_transport.to_owned(),
        relay_registration_id: relay_id,
        owner_user_id,
        show_full_details: req.show_full_details,
        updated_unix: now,
        expires_unix,
    };
    persist_live_activity(state.pg.as_deref(), &stored).await?;
    state.write_records(|r| {
        r.live_activities.insert(key, stored);
    });

    Ok(Json(LiveActivityRegisterResponse {
        registered: true,
        registration_id,
        activity_id: activity_id.to_owned(),
        incident_id: incident_id.to_owned(),
        expires_at: format_unix_rfc3339(expires_unix),
        push_transport: push_transport.to_owned(),
    }))
}

pub(super) async fn deregister_live_activity(
    State(state): State<ParityApiState>,
    Path((incident_id, activity_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let key = (incident_id.trim().to_owned(), activity_id.trim().to_owned());
    let existing = state.read_records(|r| r.live_activities.get(&key).cloned());
    if let Some(prev) = existing
        && prev.owner_user_id != caller_id()
    {
        access::require("users:write")?;
    }
    delete_live_activity_row(state.pg.as_deref(), &key.0, &key.1).await?;
    state.write_records(|r| {
        r.live_activities.remove(&key);
    });
    Ok(StatusCode::NO_CONTENT)
}

fn validate_push_target(
    relay_id: Option<&str>,
    push_token: Option<&str>,
    bundle_id: Option<&str>,
) -> Result<(&'static str, Option<String>, Option<String>), ApiError> {
    let relay = relay_id.map(str::trim).filter(|s| !s.is_empty());
    let token = push_token.map(str::trim).filter(|s| !s.is_empty());
    match (relay, token) {
        (Some(_), Some(_)) => Err(ApiError::bad_request(
            "provide either relay_registration_id or push_token, not both",
        )),
        (None, None) => Err(ApiError::bad_request(
            "relay_registration_id or push_token is required",
        )),
        (Some(id), None) => {
            if !is_valid_relay_id(id) {
                return Err(ApiError::bad_request(
                    "relay_registration_id must be 43 base64url characters",
                ));
            }
            if let Some(bundle) = bundle_id.map(str::trim).filter(|s| !s.is_empty())
                && bundle != OFFICIAL_IOS_BUNDLE_ID
            {
                return Err(ApiError::bad_request(
                    "relay push transport requires com.labtether.mobile bundle_id",
                ));
            }
            Ok(("relay", Some(id.to_owned()), None))
        }
        (None, Some(hex)) => {
            if hex.len() < 16 || hex.len() > 256 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ApiError::bad_request(
                    "push_token must be a bounded hexadecimal token",
                ));
            }
            Ok(("direct", None, Some(hex.to_owned())))
        }
    }
}

fn normalize_environment(raw: Option<&str>) -> Result<String, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok("production".to_owned()),
        Some(v) if v.eq_ignore_ascii_case("production") => Ok("production".to_owned()),
        Some(v) if v.eq_ignore_ascii_case("sandbox") => Ok("sandbox".to_owned()),
        Some(_) => Err(ApiError::bad_request(
            "environment must be production or sandbox",
        )),
    }
}

fn query_param(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == key && !v.trim().is_empty()).then(|| v.trim().to_owned())
    })
}

fn format_unix_rfc3339(ts: i64) -> String {
    let secs = ts.max(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(mo <= 2);
    (y, mo, d)
}
