//! One check in front of every route: who is calling, and may they do this.
//!
//! The Hub API token, sign-in sessions and API keys all work on every route.
//! Handlers read the caller with [`current`]. Behind the check, requests carry a
//! token that exists only inside this process, so each router's own bearer check
//! still guards it.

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
use labtether_hub_core::auth::{AuthMethod, AuthService, Principal, Role, is_api_key_format};
use labtether_hub_db::unix_now;

use crate::http_util::extract_bearer;
use crate::pg_backing::PgHubRepos;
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
}

tokio::task_local! {
    static CALLER: Caller;
}

/// Returns the caller of the request being handled, when it came through the check.
pub fn current() -> Option<Caller> {
    CALLER.try_with(Clone::clone).ok()
}

/// Returns the caller's name for lists and the audit log.
pub fn actor() -> String {
    current().map_or_else(|| HUB_TOKEN_NAME.to_owned(), |caller| caller.name)
}

#[derive(Clone)]
pub(crate) struct AccessGate {
    api_tokens: Arc<TokenRegistry>,
    auth: Arc<RwLock<AuthService>>,
    pg: Option<Arc<PgHubRepos>>,
    inside: HeaderValue,
    last_used: Arc<Mutex<HashMap<String, i64>>>,
}

impl AccessGate {
    pub(crate) fn new(
        api_tokens: Arc<TokenRegistry>,
        auth: Arc<RwLock<AuthService>>,
        pg: Option<Arc<PgHubRepos>>,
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
    let need = needed(request.method(), request.uri().path());
    if need == Need::Public {
        return next.run(request).await;
    }
    let identity = extract_bearer(request.headers()).and_then(|token| gate.identify(token));
    let Some((caller, principal)) = identity else {
        // The router behind answers 401 in its own format.
        return next.run(request).await;
    };
    if let Some(principal) = &principal
        && !allowed(&need, principal)
    {
        return refused(&need, principal);
    }
    if let Some(key_id) = &caller.key_id {
        gate.save_last_use(key_id);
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
        Need::Admin => principal.can_admin(),
    }
}

fn refused(need: &Need, principal: &Principal) -> Response {
    let message = match (principal.auth_method, need) {
        (AuthMethod::ApiKey, Need::Scope(scope)) if principal.role.has_scope(scope) => {
            format!("This API key does not have the scope {scope}.")
        }
        (AuthMethod::ApiKey, _) => "This API key is not allowed to do this.".to_owned(),
        (AuthMethod::Session, _) => {
            "Your account is not allowed to do this. Ask an admin.".to_owned()
        }
    };
    let body = serde_json::json!({"error": message, "message": message});
    (
        StatusCode::FORBIDDEN,
        [(header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response()
}
