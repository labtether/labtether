//! Read-only demo mode (`LABTETHER_DEMO_MODE=true`): middleware, browser auto-session,
//! `/api/demo/session`, and in-memory sample homelab seeding.

pub(crate) mod device_data;
pub(crate) mod incident_data;
pub(crate) mod infra_data;
pub(crate) mod seed;
mod seed_alerts;
mod seed_fleet;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use labtether_hub_core::auth::DEFAULT_SESSION_TTL_SECS;
use labtether_hub_db::unix_now;
use serde_json::json;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{self, MissedTickBehavior};

use crate::AppState;
use crate::browser::{set_session_cookie_value, with_cookie};
use crate::http_util::{ApiError, no_store_json, query_value};
use crate::routes_auth::AuthApiState;
use crate::sign_in_limit::Client;

/// Username of the read-only public demo viewer account.
pub const DEMO_USERNAME: &str = "demo";
/// Default password of the read-only demo viewer account (matches App Store Review Notes).
pub const DEFAULT_DEMO_PASSWORD: &str = "demo-viewer";
/// Exact error message returned for blocked actions in demo mode.
pub const DEMO_READ_ONLY_ERROR: &str = "This is a read-only demo instance.";

const DEMO_SESSION_LIMIT_PER_WINDOW: usize = 30;
const DEMO_SESSION_WINDOW: Duration = Duration::from_secs(60);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(300);

#[derive(Clone, Default)]
pub(crate) struct DemoControl {
    enabled: Arc<AtomicBool>,
    limiter: DemoSessionLimiter,
}

impl DemoControl {
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub(crate) fn allow_session(&self, client: Client) -> bool {
        self.limiter.allow(client)
    }
}

#[derive(Clone)]
struct DemoSessionLimiter {
    windows: Arc<Mutex<HashMap<Client, RateWindow>>>,
    limit: usize,
    window: Duration,
}

struct RateWindow {
    count: usize,
    reset_at: Instant,
}

impl Default for DemoSessionLimiter {
    fn default() -> Self {
        Self {
            windows: Arc::default(),
            limit: DEMO_SESSION_LIMIT_PER_WINDOW,
            window: DEMO_SESSION_WINDOW,
        }
    }
}

impl DemoSessionLimiter {
    fn allow(&self, key: Client) -> bool {
        let now = Instant::now();
        let mut windows = self.windows.lock().unwrap_or_else(PoisonError::into_inner);
        if windows.len() > 256 {
            windows.retain(|_, w| w.reset_at > now);
        }
        let entry = windows.entry(key).or_insert_with(|| RateWindow {
            count: 0,
            reset_at: now + self.window,
        });
        if now >= entry.reset_at {
            entry.count = 0;
            entry.reset_at = now + self.window;
        }
        if entry.count >= self.limit {
            return false;
        }
        entry.count += 1;
        true
    }
}

/// Wraps a router so every mutating request and interactive device session returns `403`.
pub(crate) fn enforce_read_only(routes: Router) -> Router {
    routes.layer(axum::middleware::from_fn(read_only_middleware))
}

async fn read_only_middleware(request: Request, next: Next) -> Response {
    if is_allowed_in_demo(request.method(), request.uri().path()) {
        return next.run(request).await;
    }
    read_only_refusal()
}

/// Returns whether `method path` is permitted while `LABTETHER_DEMO_MODE=true`.
pub(crate) fn is_allowed_in_demo(method: &Method, path: &str) -> bool {
    if is_blocked_demo_path(path) {
        return false;
    }
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return true;
    }
    if *method == Method::POST {
        return matches!(
            path,
            "/api/v2/auth/login" | "/api/v2/auth/logout" | "/api/demo/session"
        );
    }
    false
}

/// Paths that are off in demo mode even for `GET`/`HEAD` (interactive shells, screens, files,
/// agent sockets, and database backup exports).
fn is_blocked_demo_path(path: &str) -> bool {
    if matches!(
        path,
        "/api/v2/remote-view/ws"
            | "/api/v2/agents/ws"
            | "/api/v2/agents/remote-view/ws"
            | "/api/v2/backup/export"
    ) {
        return true;
    }
    if path.starts_with("/api/v2/terminal/") && path.ends_with("/ws") {
        return true;
    }
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    matches!(segments.as_slice(), ["api", "v2", "assets", _, "files", ..])
}

/// Safe read-only showcase routes the `demo` viewer may inspect in demo mode only.
///
/// Never grants write access, raw secrets, container env vars, compose files, recording streams,
/// or OIDC settings.
pub(crate) fn is_demo_viewer_read_route(method: &Method, path: &str) -> bool {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return false;
    }
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    matches!(
        segments.as_slice(),
        ["api", "v2", "audit"]
            | ["api", "v2", "audit", "events"]
            | ["api", "v2", "assets", _, "processes" | "cron"]
            | ["api", "v2", "logs"]
            | ["api", "v2", "recordings"]
            | ["api", "v2", "security", "posture"]
            | ["api", "v2", "settings"]
            | ["api", "v2", "connections"]
            | ["api", "v2", "users"]
            | ["api", "v2", "api-keys"]
            | ["api", "v2", "connectors", "docker"]
            | ["api", "v2", "connectors", "docker-registries"]
    )
}

pub(crate) fn read_only_refusal() -> Response {
    (
        StatusCode::FORBIDDEN,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "error": DEMO_READ_ONLY_ERROR,
            "message": DEMO_READ_ONLY_ERROR,
            "demo": true,
        })),
    )
        .into_response()
}

/// Mounts `/api/demo/session` (`GET`, `POST`, `HEAD`). Returns `404` when demo mode is off.
pub(crate) fn demo_router(state: AppState) -> Router {
    Router::new()
        .route(
            "/api/demo/session",
            get(handle_demo_session)
                .post(handle_demo_session)
                .head(handle_demo_session),
        )
        .with_state(state)
}

async fn handle_demo_session(
    State(state): State<AppState>,
    client: Client,
    method: Method,
    uri: Uri,
) -> Result<Response, ApiError> {
    if !state.is_demo_mode() {
        return Err(ApiError::not_found("not found"));
    }
    if method == Method::HEAD {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let (token, ttl) = issue_demo_session(state.auth(), client)?;
    let cookie = set_session_cookie_value(&token, ttl);
    let redirect = query_value(&uri, "redirect");
    if method == Method::GET || redirect.is_some() {
        let target = safe_local_redirect(redirect.unwrap_or("/"));
        let mut resp = StatusCode::SEE_OTHER.into_response();
        if let Ok(location) = HeaderValue::from_str(&target) {
            resp.headers_mut().insert(header::LOCATION, location);
        }
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return Ok(with_cookie(resp, &cookie));
    }
    let resp = no_store_json(
        StatusCode::OK,
        json!({
            "username": DEMO_USERNAME,
            "role": "viewer",
            "demo_mode": true,
        }),
    );
    Ok(with_cookie(resp, &cookie))
}

/// Issues a real read-only session token for the `demo` viewer account, rate-limited per client.
pub(crate) fn issue_demo_session(
    auth: &AuthApiState,
    client: Client,
) -> Result<(String, i64), ApiError> {
    if !auth.demo().allow_session(client) {
        return Err(
            ApiError::too_many_requests("Too many demo sign-in requests. Wait a moment.")
                .with_no_store(),
        );
    }
    let service = auth.accounts().service();
    let user = service
        .list_users()
        .map_err(|_| ApiError::internal("demo session unavailable"))?
        .into_iter()
        .find(|u| u.username == DEMO_USERNAME)
        .ok_or_else(|| ApiError::internal("demo session unavailable"))?;
    let (token, session) = service
        .issue_session(&user.id, DEFAULT_SESSION_TTL_SECS)
        .map_err(|_| ApiError::internal("demo session unavailable"))?;
    let ttl = (session.expires_unix - unix_now()).max(0);
    Ok((token, ttl))
}

/// Ensures `?redirect=` stays strictly relative to this Hub (prevents open redirects).
pub(crate) fn safe_local_redirect(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\\')
        || !trimmed.starts_with('/')
        || trimmed.starts_with("//")
        || trimmed.chars().any(char::is_control)
    {
        return "/".to_owned();
    }
    trimmed.to_owned()
}

/// Periodically refreshes sample node timestamps and appends fresh telemetry points so a
/// long-running demo instance stays alive without outbound network calls.
pub fn spawn_keepalive(state: AppState, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        if *shutdown.borrow() {
            return;
        }
        let mut ticker = time::interval(KEEPALIVE_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        ticker.tick().await;
        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if *shutdown.borrow() {
                        break;
                    }
                    seed::refresh_demo_pulse(&state, unix_now()).await;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: open redirect via `?redirect=` on `/api/demo/session` sends visitors to another site.
    #[test]
    fn safe_local_redirect_rejects_external_targets() {
        assert_eq!(safe_local_redirect("/devices"), "/devices");
        assert_eq!(safe_local_redirect("/alerts?tab=open"), "/alerts?tab=open");
        assert_eq!(safe_local_redirect("https://evil.example"), "/");
        assert_eq!(safe_local_redirect("//evil.example/path"), "/");
        assert_eq!(safe_local_redirect("\\evil.example"), "/");
        assert_eq!(safe_local_redirect("/bad\r\nheader"), "/");
    }
}
