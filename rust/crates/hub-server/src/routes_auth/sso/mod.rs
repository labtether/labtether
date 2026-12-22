//! Single sign-on with OpenID Connect: authorization code with PKCE, state and nonce.
//!
//! The app that signs in keeps the PKCE verifier. The Hub keeps the state and the nonce,
//! checks the verifier itself and passes it on to the provider, which checks it again.

mod flow;
mod people;
mod provider;
mod settings;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::routing::{get, post};
use labtether_hub_db::pg_sign_in::{PgSsoSettings, SSO_SCOPE, SSO_SECRET};
use tokio::sync::Mutex as AsyncMutex;

use super::AuthApiState;
use crate::data_key::KeySlot;
use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;
use crate::sign_in_limit::Client;
use provider::{Problem, Provider};

/// Time to sign in at the provider.
const PENDING_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_PENDING: usize = 1024;
const MAX_PENDING_PER_CLIENT: usize = 16;
/// The provider's addresses and keys are read again after this time.
const PROVIDER_TTL: Duration = Duration::from_secs(60 * 60);
/// A provider that did not answer is not asked again for this long.
const FAILED_FOR: Duration = Duration::from_secs(5);

pub(super) fn routes() -> Router<AuthApiState> {
    Router::new()
        .route("/api/v2/auth/providers", get(flow::ways))
        .route("/api/v2/auth/oidc/start", post(flow::start))
        .route("/api/v2/auth/oidc/callback", post(flow::finish))
        .route(
            "/api/v2/settings/oidc",
            get(settings::read).put(settings::save),
        )
        .route("/api/v2/settings/oidc/test", post(settings::test))
}

#[derive(Clone)]
struct Saved {
    settings: Arc<PgSsoSettings>,
    sealed_secret: Option<Vec<u8>>,
}

/// Settings that are on, with the client secret.
struct Ready {
    settings: Arc<PgSsoSettings>,
    secret: Option<String>,
}

/// A sign-in that is open in somebody's browser.
struct Pending {
    client: Client,
    redirect_uri: String,
    code_challenge: String,
    nonce: String,
    until: Instant,
}

/// What was last read from the provider, and with which settings.
#[derive(Default)]
struct Known {
    settings: Option<Arc<PgSsoSettings>>,
    provider: Option<(Arc<Provider>, Instant)>,
    failed: Option<(Problem, Instant)>,
}

#[derive(Clone, Default)]
pub(super) struct SingleSignOn {
    pub(super) key: KeySlot,
    saved: Arc<RwLock<Option<Saved>>>,
    /// Settings are saved, and people looked up and added, one at a time.
    changes: Arc<AsyncMutex<()>>,
    /// By the hash of the state.
    pending: Arc<Mutex<HashMap<String, Pending>>>,
    known: Arc<AsyncMutex<Known>>,
}

impl SingleSignOn {
    pub(super) async fn hydrate_from_pg(&self, pg: &PgHubRepos) -> Result<(), String> {
        let failed = |err| format!("hydrate single sign-on: {err}");
        let settings = pg.auth.get_sso_settings().await.map_err(failed)?;
        let sealed_secret = pg.auth.get_sso_secret().await.map_err(failed)?;
        self.put(settings.map(|settings| Saved {
            settings: Arc::new(settings),
            sealed_secret,
        }));
        Ok(())
    }

    fn put(&self, saved: Option<Saved>) {
        *self.saved.write().unwrap_or_else(PoisonError::into_inner) = saved;
    }

    fn saved(&self) -> Option<Saved> {
        let saved = self.saved.read().unwrap_or_else(PoisonError::into_inner);
        saved.clone()
    }

    fn open_secret(&self, saved: &Saved) -> Result<Option<String>, ApiError> {
        let Some(sealed) = &saved.sealed_secret else {
            return Ok(None);
        };
        let secret = self.key.get().open(SSO_SCOPE, SSO_SECRET, sealed);
        secret.map(Some).ok_or_else(|| {
            ApiError::conflict(
                "The Hub cannot read the client secret, because its encryption key is missing or has changed. Enter the client secret again.",
            )
        })
    }

    /// The settings, when single sign-on is on.
    fn ready(&self) -> Result<Ready, ApiError> {
        let saved = self.saved().filter(|saved| saved.settings.enabled);
        let saved = saved.ok_or_else(|| {
            ApiError::not_found("Single sign-on is off on this Hub.").with_code("sso_off")
        })?;
        Ok(Ready {
            secret: self.open_secret(&saved)?,
            settings: saved.settings,
        })
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<String, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns what the provider publishes. `stale` is an answer that turned out to be old.
    async fn provider(
        &self,
        settings: &Arc<PgSsoSettings>,
        stale: Option<&Arc<Provider>>,
    ) -> Result<Arc<Provider>, Problem> {
        let mut known = self.known.lock().await;
        let same = known.settings.as_ref();
        if !same.is_some_and(|same| Arc::ptr_eq(same, settings)) {
            *known = Known {
                settings: Some(Arc::clone(settings)),
                ..Known::default()
            };
        }
        if let Some((provider, read)) = &known.provider
            && read.elapsed() < PROVIDER_TTL
            && stale.is_none_or(|stale| !Arc::ptr_eq(stale, provider))
        {
            return Ok(Arc::clone(provider));
        }
        if let Some((problem, at)) = &known.failed
            && at.elapsed() < FAILED_FOR
        {
            return Err(problem.clone());
        }
        match Provider::read(settings).await {
            Ok(provider) => {
                let provider = Arc::new(provider);
                known.provider = Some((Arc::clone(&provider), Instant::now()));
                known.failed = None;
                Ok(provider)
            }
            Err(problem) => {
                known.failed = Some((problem.clone(), Instant::now()));
                Err(problem)
            }
        }
    }
}
