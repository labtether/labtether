//! Admin, identity, alert policy, log, audit, and health routes for the Rust Hub.

use std::sync::{Arc, RwLock};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use labtether_hub_db::{HubStore, MemoryStore, unix_now};

const MAX_RECORDS: usize = 10_000;
const MAX_LOG_BYTES: usize = 8_192;
const DEFAULT_LIMIT: usize = 200;
const MAX_LIMIT: usize = 1_000;

/// Shared state for the authenticated admin API sub-router.
#[derive(Clone)]
pub struct AdminApiState {
    token: Arc<str>,
    principal: Arc<str>,
    role: Arc<str>,
    store: Arc<dyn HubStore>,
    inner: Arc<RwLock<AdminRecords>>,
}

#[derive(Default)]
struct AdminRecords {
    next_id: u64,
    users: Vec<UserRecord>,
    keys: Vec<ApiKeyRecord>,
    rules: Vec<AlertRule>,
    silences: Vec<AlertSilence>,
    logs: Vec<LogEntry>,
    audit: Vec<AuditEvent>,
}

impl AdminRecords {
    fn id(&mut self, prefix: &str) -> String {
        self.next_id = self.next_id.saturating_add(1);
        format!("{prefix}-{}", self.next_id)
    }

    fn audit(&mut self, actor: &str, event: &str, target: &str, summary: String) {
        let id = self.id("audit");
        let ev = AuditEvent {
            id,
            event_type: event.into(),
            actor_id: actor.into(),
            target: target.into(),
            decision: "applied".into(),
            summary,
            timestamp_unix: unix_now(),
        };
        push_cap(&mut self.audit, ev);
    }
}

impl AdminApiState {
    pub fn new(store: Arc<dyn HubStore>, bearer_token: impl Into<String>) -> Self {
        Self::with_principal(store, bearer_token, "admin-token", "admin")
    }

    pub fn with_principal(
        store: Arc<dyn HubStore>,
        bearer_token: impl Into<String>,
        principal_id: impl Into<String>,
        role: impl Into<String>,
    ) -> Self {
        let r = role.into().trim().to_ascii_lowercase();
        let norm = if matches!(r.as_str(), "owner" | "admin" | "operator") {
            r
        } else {
            "viewer".into()
        };
        Self {
            token: Arc::from(bearer_token.into()),
            principal: Arc::from(principal_id.into()),
            role: Arc::from(norm),
            store,
            inner: Arc::new(RwLock::new(AdminRecords::default())),
        }
    }

    pub fn in_memory(bearer_token: impl Into<String>) -> Self {
        Self::new(Arc::new(MemoryStore::new()), bearer_token)
    }

    pub fn store(&self) -> &Arc<dyn HubStore> {
        &self.store
    }

    fn auth(&self, h: &HeaderMap) -> bool {
        let exp = self.token.as_bytes();
        h.get(http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .is_some_and(|t| !t.is_empty() && !exp.is_empty() && ct_eq(t.as_bytes(), exp))
    }

    fn rd(&self, h: &HeaderMap, f: impl FnOnce(&AdminRecords) -> Response) -> Response {
        if !self.auth(h) {
            return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
        }
        self.inner
            .read()
            .map(|g| f(&g))
            .unwrap_or_else(|_| lock_err())
    }

    fn wr(&self, h: &HeaderMap, f: impl FnOnce(&mut AdminRecords) -> Response) -> Response {
        if !self.auth(h) {
            return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
        }
        self.inner
            .write()
            .map(|mut g| f(&mut g))
            .unwrap_or_else(|_| lock_err())
    }
}

mod models;
#[cfg(test)]
mod tests;

pub use models::{
    AlertRule, AlertSilence, ApiKeyRecord, AuditEvent, ErrorResponse, HealthCheck, LogEntry,
    UserRecord, WhoamiResponse,
};

/// Mounts authenticated Hub admin, alert policy, log, audit, and health routes.
pub fn admin_router(state: AdminApiState) -> Router {
    Router::new()
        .route("/api/v2/whoami", get(whoami))
        .route("/api/v2/users", get(list_users).post(create_user))
        .route("/api/v2/api-keys", get(list_keys).post(create_key))
        .route("/api/v2/api-keys/{id}", delete(delete_key))
        .route("/api/v2/alerts/rules", get(list_rules).post(create_rule))
        .route(
            "/api/v2/alerts/silences",
            get(list_silences).post(create_silence),
        )
        .route("/api/v2/logs", get(list_logs).post(ingest_log))
        .route("/api/v2/audit", get(list_audit))
        .route("/api/v2/health/checks", get(health_checks))
        .with_state(state)
}

async fn whoami(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    if !s.auth(&h) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    }
    let body = WhoamiResponse {
        user_id: s.principal.to_string(),
        role: s.role.to_string(),
        auth_type: "bearer_token".into(),
        scopes: vec!["*".into()],
    };
    Json(body).into_response()
}

async fn list_users(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    s.rd(&h, |g| Json(g.users.clone()).into_response())
}

async fn list_keys(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    s.rd(&h, |g| Json(g.keys.clone()).into_response())
}

async fn list_rules(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    s.rd(&h, |g| Json(g.rules.clone()).into_response())
}

async fn list_silences(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    s.rd(&h, |g| Json(g.silences.clone()).into_response())
}

async fn create_user(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(mut u): Json<UserRecord>,
) -> Response {
    u.username = u.username.trim().to_ascii_lowercase();
    let Some(role) = parse_role(&u.role) else {
        return bad("invalid role");
    };
    if u.username.is_empty() {
        return bad("username is required");
    }
    u.role = role.into();
    u.auth_provider = fallback(&u.auth_provider, "local");
    u.created_unix = unix_now();
    s.wr(&h, |g| {
        if g.users.iter().any(|x| x.username == u.username) {
            return err(StatusCode::CONFLICT, "conflict", "username exists");
        }
        u.id = g.id("user");
        g.audit(&s.principal, "auth.user.created", &u.id, u.username.clone());
        g.users.push(u.clone());
        (StatusCode::CREATED, Json(u)).into_response()
    })
}

async fn create_key(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(mut k): Json<ApiKeyRecord>,
) -> Response {
    k.name = k.name.trim().into();
    let now = unix_now();
    let Some(role) = parse_role(&k.role) else {
        return bad("invalid role");
    };
    if k.name.is_empty() || k.expires_unix.is_some_and(|e| e <= now) {
        return bad("invalid API key");
    }
    k.role = role.into();
    k.scopes = clean_list(k.scopes);
    k.allowed_assets = clean_list(k.allowed_assets);
    k.created_unix = now;
    k.revoked = false;
    s.wr(&h, |g| {
        k.id = g.id("key");
        g.audit(&s.principal, "api_key.created", &k.id, k.name.clone());
        g.keys.push(k.clone());
        (StatusCode::CREATED, Json(k)).into_response()
    })
}

async fn delete_key(
    State(s): State<AdminApiState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Response {
    s.wr(&h, |g| {
        let Some(pos) = g.keys.iter().position(|k| k.id == id) else {
            return err(StatusCode::NOT_FOUND, "not_found", "API key not found");
        };
        let rem = g.keys.remove(pos);
        g.audit(&s.principal, "api_key.deleted", &rem.id, rem.name);
        StatusCode::NO_CONTENT.into_response()
    })
}

async fn create_rule(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(mut r): Json<AlertRule>,
) -> Response {
    r.name = r.name.trim().into();
    r.metric = r.metric.trim().into();
    r.comparator = fallback(&r.comparator, "gt").to_ascii_lowercase();
    r.severity = fallback(&r.severity, "warning").to_ascii_lowercase();
    let valid_cmp = matches!(
        r.comparator.as_str(),
        "gt" | "gte" | "lt" | "lte" | "eq" | "ne"
    );
    let valid_sev = matches!(r.severity.as_str(), "info" | "warning" | "critical");
    if r.name.is_empty()
        || r.metric.is_empty()
        || !r.threshold.is_finite()
        || !valid_cmp
        || !valid_sev
    {
        return bad("invalid alert rule");
    }
    r.asset_id = r
        .asset_id
        .map(|a| a.trim().into())
        .filter(|a: &String| !a.is_empty());
    r.created_unix = unix_now();
    r.status = if r.enabled { "enabled" } else { "disabled" }.into();
    r.kind = r.metric.clone();
    r.target_scope = r.asset_id.clone().unwrap_or_else(|| "fleet".into());
    r.updated_unix = r.created_unix;
    s.wr(&h, |g| {
        r.id = g.id("rule");
        g.audit(&s.principal, "alert.rule.created", &r.id, r.name.clone());
        g.rules.push(r.clone());
        (StatusCode::CREATED, Json(r)).into_response()
    })
}

async fn create_silence(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(mut sil): Json<AlertSilence>,
) -> Response {
    let now = unix_now();
    sil.matcher = sil.matcher.trim().into();
    sil.reason = sil.reason.trim().into();
    if sil.starts_unix == 0 {
        sil.starts_unix = now;
    }
    if sil.matcher.is_empty() || sil.ends_unix <= sil.starts_unix {
        return bad("invalid silence window");
    }
    sil.created_by = s.principal.to_string();
    sil.created_unix = now;
    if sil.matchers.is_empty() {
        let (key, value) = match sil.matcher.split_once('=') {
            Some((k, v)) if !k.trim().is_empty() && !v.trim().is_empty() => {
                (k.trim().to_owned(), v.trim().to_owned())
            }
            _ => ("asset_id".to_owned(), sil.matcher.clone()),
        };
        sil.matchers.insert(key, value);
    }
    s.wr(&h, |g| {
        sil.id = g.id("silence");
        g.audit(
            &s.principal,
            "alert.silence.created",
            &sil.id,
            sil.matcher.clone(),
        );
        g.silences.push(sil.clone());
        (StatusCode::CREATED, Json(sil)).into_response()
    })
}

async fn list_logs(State(s): State<AdminApiState>, h: HeaderMap, uri: Uri) -> Response {
    let q = uri.query().unwrap_or_default();
    let Some(limit) = parse_limit(q) else {
        return bad("invalid limit");
    };
    let (asset, level) = (
        qparam(q, "asset_id"),
        qparam(q, "level").map(|l| norm_level(&l)),
    );
    s.rd(&h, |g| {
        let items: Vec<_> = g
            .logs
            .iter()
            .rev()
            .filter(|e| {
                asset.as_deref().is_none_or(|id| e.asset_id == id)
                    && level.as_deref().is_none_or(|l| e.level == l)
            })
            .take(limit)
            .cloned()
            .collect();
        Json(items).into_response()
    })
}

async fn ingest_log(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(mut e): Json<LogEntry>,
) -> Response {
    e.asset_id = e.asset_id.trim().into();
    e.message = e.message.trim().into();
    e.level = norm_level(&fallback(&e.level, "info"));
    let lvl_ok = matches!(e.level.as_str(), "debug" | "info" | "warn" | "error");
    if e.asset_id.is_empty() || e.message.is_empty() || e.message.len() > MAX_LOG_BYTES || !lvl_ok {
        return bad("invalid log entry");
    }
    e.source = fallback(&e.source, "agent");
    if e.timestamp_unix == 0 {
        e.timestamp_unix = unix_now();
    }
    s.wr(&h, |g| {
        e.id = g.id("log");
        push_cap(&mut g.logs, e.clone());
        (StatusCode::CREATED, Json(e)).into_response()
    })
}

async fn list_audit(State(s): State<AdminApiState>, h: HeaderMap, uri: Uri) -> Response {
    let Some(limit) = parse_limit(uri.query().unwrap_or_default()) else {
        return bad("invalid limit");
    };
    s.rd(&h, |g| {
        Json(
            g.audit
                .iter()
                .rev()
                .take(limit)
                .cloned()
                .collect::<Vec<_>>(),
        )
        .into_response()
    })
}

async fn health_checks(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    if !s.auth(&h) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    }
    let ts = unix_now();
    let mk = |name: &str, res: Result<String, &str>| HealthCheck {
        name: name.into(),
        status: if res.is_ok() { "ok" } else { "error" }.into(),
        detail: res.unwrap_or_else(str::to_owned),
        checked_unix: ts,
    };
    let inv = s
        .store
        .list_assets()
        .await
        .map(|a| format!("{} devices", a.len()))
        .map_err(|_| "read failed");
    let al = s
        .store
        .list_alerts()
        .await
        .map(|a| format!("{} active alerts", a.iter().filter(|i| i.active).count()))
        .map_err(|_| "read failed");
    let pol = s
        .inner
        .read()
        .map(|g| {
            format!(
                "{} rules, {} silences, {} logs",
                g.rules.len(),
                g.silences.len(),
                g.logs.len()
            )
        })
        .map_err(|_| "lock unavailable");
    Json(vec![
        mk("inventory_store", inv),
        mk("alert_store", al),
        mk("admin_policy_store", pol),
    ])
    .into_response()
}

fn push_cap<T>(buf: &mut Vec<T>, item: T) {
    if buf.len() >= MAX_RECORDS {
        buf.remove(0);
    }
    buf.push(item);
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

fn parse_role(raw: &str) -> Option<&'static str> {
    match fallback(raw, "viewer").to_ascii_lowercase().as_str() {
        "admin" => Some("admin"),
        "operator" => Some("operator"),
        "viewer" => Some("viewer"),
        _ => None,
    }
}

fn fallback(raw: &str, dflt: &str) -> String {
    let t = raw.trim();
    if t.is_empty() { dflt } else { t }.into()
}

fn norm_level(raw: &str) -> String {
    let l = raw.trim().to_ascii_lowercase();
    if l == "warning" { "warn".into() } else { l }
}

fn clean_list(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|s| s.trim().into())
        .filter(|s: &String| !s.is_empty())
        .collect()
}

fn qparam(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|p| {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        (pct(k)? == key)
            .then(|| pct(v))
            .flatten()
            .map(|s| s.trim().into())
            .filter(|s: &String| !s.is_empty())
    })
}

fn parse_limit(q: &str) -> Option<usize> {
    match qparam(q, "limit") {
        None => Some(DEFAULT_LIMIT),
        Some(raw) => raw
            .parse::<usize>()
            .ok()
            .filter(|&n| n > 0)
            .map(|n| n.min(MAX_LIMIT)),
    }
}

fn pct(s: &str) -> Option<String> {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn err(st: StatusCode, code: &str, msg: &str) -> Response {
    (
        st,
        Json(ErrorResponse {
            error: code.into(),
            message: msg.into(),
        }),
    )
        .into_response()
}
fn bad(msg: &str) -> Response {
    err(StatusCode::BAD_REQUEST, "bad_request", msg)
}
fn lock_err() -> Response {
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "lock unavailable",
    )
}
