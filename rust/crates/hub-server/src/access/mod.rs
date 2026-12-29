//! One check in front of every route: who is calling, and may they do this.
//!
//! The Hub API token, sign-in sessions and API keys all work on every route. Without one of
//! them, only the routes that [`routes`] calls public go further. Handlers read the caller with
//! [`current`]. Behind the check, requests carry a token that exists only inside this process,
//! so each router's own bearer check still guards it.

mod routes;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use aws_lc_rs::rand;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use data_encoding::HEXLOWER;
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::auth::{
    AuthMethod, AuthService, Principal, Role, is_api_key_format, scope_allows,
};
use labtether_hub_db::unix_now;

use crate::demo::is_demo_viewer_read_route;
use crate::http_util::{ApiError, extract_bearer};
use crate::pg_backing::PgHubRepos;
use crate::restore_hold::RestoreHold;
use crate::routes_auth::AuthKind;
use routes::{Need, needed};

/// Name used in lists and the audit log for a request made with the Hub API token.
pub const HUB_TOKEN_NAME: &str = "api-token";
/// Saves the last use of an API key at most this often.
const LAST_USED_SAVE_SECS: i64 = 60;

/// The person, key or Hub token behind a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub kind: AuthKind,
    pub key_id: Option<String>,
    pub scopes: Vec<String>,
}

impl Caller {
    pub(crate) fn hub_token() -> Self {
        Self {
            id: HUB_TOKEN_NAME.to_owned(),
            name: HUB_TOKEN_NAME.to_owned(),
            role: Role::Admin,
            kind: AuthKind::ApiToken,
            key_id: None,
            scopes: vec!["*".to_owned()],
        }
    }

    pub(crate) fn from_principal(principal: Principal) -> Self {
        Self {
            id: principal.user_id,
            name: principal.username,
            role: principal.role,
            kind: match principal.auth_method {
                AuthMethod::Session => AuthKind::Session,
                AuthMethod::ApiKey => AuthKind::ApiKey,
            },
            key_id: principal.key_id,
            scopes: principal.scopes,
        }
    }

    fn may(&self, scope: &str) -> bool {
        match self.kind {
            AuthKind::ApiToken => true,
            AuthKind::Session => self.role.has_scope(scope),
            AuthKind::ApiKey => self.role.has_scope(scope) && scope_allows(&self.scopes, scope),
        }
    }
}

/// Lets an open WebSocket check that its caller still has the access it began with.
#[derive(Clone)]
pub(crate) struct Standing {
    gate: AccessGate,
    token: Arc<str>,
    need: Need,
}

impl Standing {
    pub(crate) fn holds(&self) -> bool {
        if self.gate.hold.refusal().is_some() {
            return false;
        }
        match self.gate.identify(&self.token) {
            Some((_, Some(principal))) => allowed(&self.need, &principal),
            Some((_, None)) => true,
            None => false,
        }
    }

    /// Whether the caller has `scope` as well, for a WebSocket that does more than its route
    /// says.
    pub(crate) fn may(&self, scope: &str) -> bool {
        let caller = self.gate.identify(&self.token);
        caller.is_some_and(|(caller, _)| caller.may(scope))
    }
}

tokio::task_local! {
    static CALLER: Caller;
}

/// Returns the caller of the request being handled, when it came through the check.
pub fn current() -> Option<Caller> {
    CALLER.try_with(Clone::clone).ok()
}

/// Refuses the caller of this request when it lacks `scope`, for a request that does more
/// than its route says. Only the check in front knows callers; a router on its own passes.
pub(crate) fn require(scope: &str) -> Result<(), ApiError> {
    match current() {
        Some(caller) if !caller.may(scope) => {
            let message = missing(caller.kind, caller.role, scope);
            Err(ApiError::forbidden(message).with_no_store())
        }
        _ => Ok(()),
    }
}

/// Whether this caller may read what a program on a device wrote, as [`Need::Inside`] asks. For
/// a list that everybody may read and that quotes such a program.
pub(crate) fn may_look_inside() -> bool {
    current().is_none_or(|caller| caller.role.can_operate())
}

/// Returns the caller's name for lists and the audit log.
pub fn actor() -> String {
    current().map_or_else(|| HUB_TOKEN_NAME.to_owned(), |caller| caller.name)
}

/// Tells one caller's open terminals from another's. Two people never share a key, and an
/// API key has its own.
pub(crate) fn owner_key() -> String {
    let Some(caller) = current() else {
        return HUB_TOKEN_NAME.to_owned();
    };
    match (caller.kind, caller.key_id) {
        (AuthKind::ApiToken, _) => HUB_TOKEN_NAME.to_owned(),
        (AuthKind::Session, _) => format!("person:{}", caller.id),
        (AuthKind::ApiKey, key) => format!("key:{}", key.unwrap_or(caller.id)),
    }
}

#[derive(Clone)]
pub(crate) struct AccessGate {
    api_tokens: Arc<TokenRegistry>,
    auth: Arc<RwLock<AuthService>>,
    pg: Option<Arc<PgHubRepos>>,
    inside: HeaderValue,
    last_used: Arc<Mutex<HashMap<String, i64>>>,
    hold: RestoreHold,
    demo_mode: bool,
}

impl AccessGate {
    pub(crate) fn new(
        api_tokens: Arc<TokenRegistry>,
        auth: Arc<RwLock<AuthService>>,
        pg: Option<Arc<PgHubRepos>>,
        hold: RestoreHold,
        demo_mode: bool,
    ) -> Self {
        let mut bytes = [0_u8; 32];
        rand::fill(&mut bytes).expect("system random generator");
        let inside = HEXLOWER.encode(&bytes);
        api_tokens.allow(&inside);
        let mut header = HeaderValue::from_str(&format!("Bearer {inside}"))
            .expect("hex token is a valid header value");
        header.set_sensitive(true);
        Self {
            api_tokens,
            auth,
            pg,
            inside: header,
            last_used: Arc::default(),
            hold,
            demo_mode,
        }
    }

    pub(crate) fn protect(self, routes: Router) -> Router {
        routes.layer(axum::middleware::from_fn_with_state(self, check))
    }

    fn identify(&self, token: &str) -> Option<(Caller, Option<Principal>)> {
        if self.api_tokens.verify(token).is_ok() {
            return Some((Caller::hub_token(), None));
        }
        let auth = self.auth.read().unwrap_or_else(PoisonError::into_inner);
        let principal = if is_api_key_format(token) {
            auth.validate_api_key(token)
        } else {
            auth.validate_session(token)
        }
        .ok()?;
        Some((Caller::from_principal(principal.clone()), Some(principal)))
    }

    fn save_last_use(&self, key_id: &str) {
        let Some(pg) = self.pg.clone() else { return };
        let now = unix_now();
        {
            let mut saved = self
                .last_used
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let last = saved.entry(key_id.to_owned()).or_insert(0);
            if now - *last < LAST_USED_SAVE_SECS {
                return;
            }
            *last = now;
        }
        let key_id = key_id.to_owned();
        tokio::spawn(async move {
            let _ = pg.auth.touch_api_key_last_used(&key_id, now).await;
        });
    }
}

async fn check(State(gate): State<AccessGate>, mut request: Request, next: Next) -> Response {
    if let Some(refusal) = gate.hold.refusal()
        && !matches!(request.uri().path(), "/" | "/healthz")
    {
        return refusal.into_response();
    }
    let need = needed(request.method(), request.uri().path());
    if need == Need::Public {
        return next.run(request).await;
    }
    let identity = extract_bearer(request.headers()).and_then(|token| gate.identify(token));
    let Some((caller, principal)) = identity else {
        // Here and not in the routers behind, so that a new route cannot forget it.
        return ApiError::unauthorized().with_no_store().into_response();
    };
    if let Some(principal) = &principal
        && !allowed(&need, principal)
        && !(gate.demo_mode && is_demo_viewer_read_route(request.method(), request.uri().path()))
    {
        return refused(&need, principal);
    }
    if let Some(key_id) = &caller.key_id {
        gate.save_last_use(key_id);
    }
    if request.headers().contains_key(header::UPGRADE)
        && let Some(token) = extract_bearer(request.headers()).map(Arc::from)
    {
        let gate = gate.clone();
        request
            .extensions_mut()
            .insert(Standing { gate, token, need });
    }
    // Sign-out needs the real token.
    if !request.uri().path().starts_with("/api/v2/auth/") {
        request
            .headers_mut()
            .insert(header::AUTHORIZATION, gate.inside.clone());
    }
    CALLER.scope(caller, next.run(request)).await
}

fn allowed(need: &Need, principal: &Principal) -> bool {
    match need {
        Need::Public | Need::SignedIn => true,
        Need::Own(scope) => {
            principal.auth_method == AuthMethod::Session || principal.has_scope(scope)
        }
        Need::Scope(scope) => principal.has_scope(scope),
        Need::AnyScope(scopes) => scopes.iter().any(|scope| principal.has_scope(scope)),
        Need::Inside(scope) => principal.role.can_operate() && principal.has_scope(scope),
        Need::Admin => principal.can_admin(),
    }
}

/// Says what a caller lacks. `scope` is empty when no scope would help.
fn missing(kind: AuthKind, role: Role, scope: &str) -> String {
    match kind {
        AuthKind::Session => "Your account is not allowed to do this. Ask an admin.".to_owned(),
        _ if !scope.is_empty() && role.has_scope(scope) => {
            format!("This API key does not have the scope {scope}.")
        }
        _ => "This API key is not allowed to do this.".to_owned(),
    }
}

fn refused(need: &Need, principal: &Principal) -> Response {
    let kind = Caller::from_principal(principal.clone()).kind;
    let scope: &str = match need {
        Need::Scope(scope) => scope,
        Need::AnyScope(scopes) => scopes
            .iter()
            .copied()
            .find(|scope| principal.role.has_scope(scope))
            .unwrap_or(""),
        Need::Inside(scope) if principal.role.can_operate() => scope,
        _ => "",
    };
    let message = missing(kind, principal.role, scope);
    let body = serde_json::json!({"error": message, "message": message});
    (
        StatusCode::FORBIDDEN,
        [(header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response()
}
