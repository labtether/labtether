//! A sign-in with a provider: hand out the page for the browser, then take the code.

use std::sync::Arc;
use std::time::Instant;

use axum::Extension;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use labtether_client_core::sso::{
    DESKTOP_REDIRECT_URI, LocalWay, OidcWay, PHONE_REDIRECT_URI, SignInWays, SsoFinish, SsoStart,
    SsoStarted, WEB_REDIRECT_PATH, challenge_of,
};
use labtether_hub_core::auth::sso::{TokenProblem, identity};
use labtether_hub_db::unix_now;

use super::provider::Exchange;
use super::{MAX_PENDING, MAX_PENDING_PER_CLIENT, PENDING_TTL, Pending, people};
use crate::browser::PageOrigin;
use crate::http_util::{ApiError, ct_eq, no_store_json, read_json_body};
use crate::routes_auth::two_factor::random_token;
use crate::routes_auth::{AuthApiState, MAX_REQUEST_BYTES, sha256_hex, start_session};
use crate::sign_in_limit::Client;

/// `GET /api/v2/auth/providers`
pub(super) async fn ways(State(state): State<AuthApiState>) -> Response {
    let on = state.sso.saved().filter(|saved| saved.settings.enabled);
    let ways = SignInWays {
        local: LocalWay { enabled: true },
        oidc: OidcWay {
            enabled: on.is_some(),
            display_name: on.map_or_else(String::new, |on| on.settings.display_name.clone()),
        },
    };
    no_store_json(StatusCode::OK, ways)
}

/// `POST /api/v2/auth/oidc/start`
pub(super) async fn start(
    State(state): State<AuthApiState>,
    client: Client,
    page: Option<Extension<PageOrigin>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let start: SsoStart = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let ready = state.sso.ready()?;
    let page = page.is_some_and(|Extension(PageOrigin(origin))| {
        start.redirect_uri == format!("{origin}{WEB_REDIRECT_PATH}")
    });
    if !page && !is_allowed(&start.redirect_uri, &headers) {
        return Err(ApiError::bad_request(
            "This app cannot use single sign-on on this Hub.",
        ));
    }
    if start.code_challenge_method != "S256" || !is_token(&start.code_challenge, 43..=43) {
        return Err(ApiError::bad_request(
            "The sign-in needs an S256 challenge.",
        ));
    }
    let provider = state.sso.provider(&ready.settings, None).await?;
    let (secret_state, nonce) = (random_token()?, random_token()?);
    let auth_url = provider.sign_in_page(
        &ready.settings,
        &start.redirect_uri,
        &secret_state,
        &nonce,
        &start.code_challenge,
    )?;
    let now = Instant::now();
    {
        let mut pending = state.sso.pending();
        pending.retain(|_, one| one.until > now);
        let same_client = pending.values().filter(|one| one.client == client);
        if pending.len() >= MAX_PENDING || same_client.count() >= MAX_PENDING_PER_CLIENT {
            return Err(ApiError::too_many_requests(
                "Too many sign-ins are open. Try again in 10 minutes.",
            ));
        }
        let one = Pending {
            client,
            redirect_uri: start.redirect_uri,
            code_challenge: start.code_challenge,
            nonce,
            until: now + PENDING_TTL,
        };
        pending.insert(sha256_hex(&secret_state), one);
    }
    let started = SsoStarted {
        auth_url,
        state: secret_state,
        expires_unix: unix_now().saturating_add(PENDING_TTL.as_secs().cast_signed()),
    };
    Ok(no_store_json(StatusCode::OK, started))
}

/// `POST /api/v2/auth/oidc/callback`
pub(super) async fn finish(
    State(state): State<AuthApiState>,
    client: Client,
    body: Body,
) -> Result<Response, ApiError> {
    let finish: SsoFinish = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let pending = take_pending(&state, &finish).map_err(ApiError::with_no_store)?;
    let result = match sign_in(&state, &finish, &pending).await {
        Ok(user_id) => {
            let _changes = state.accounts.hold_changes().await;
            start_session(&state, &user_id, "With single sign-on.").await
        }
        Err(refused) => {
            let detail = format!("Single sign-on from {client}. {}", refused.message());
            let audit = state.accounts.audit();
            audit
                .record_for("unknown", "auth.login", "", "denied", &detail)
                .await;
            Err(refused)
        }
    };
    result.map_err(ApiError::with_no_store)
}

/// Finds the sign-in that `finish` ends. It is taken out before anything else happens, so a
/// state works once.
fn take_pending(state: &AuthApiState, finish: &SsoFinish) -> Result<Pending, ApiError> {
    let pending = state.sso.pending().remove(&sha256_hex(&finish.state));
    let pending = pending.filter(|pending| {
        pending.until > Instant::now()
            && pending.redirect_uri == finish.redirect_uri
            && is_token(&finish.code_verifier, 43..=128)
            && ct_eq(
                challenge_of(&finish.code_verifier).as_bytes(),
                pending.code_challenge.as_bytes(),
            )
    });
    // One sentence for all of these, so nobody learns which part was wrong.
    pending.ok_or_else(|| {
        ApiError::bad_request("This sign-in has expired or was already used. Start again.")
            .with_code("start_again")
    })
}

/// Returns the id of the account that `finish` signs in to.
async fn sign_in(
    state: &AuthApiState,
    finish: &SsoFinish,
    pending: &Pending,
) -> Result<String, ApiError> {
    if finish.code.is_empty() || finish.code.len() > 4096 {
        return Err(ApiError::bad_request(
            "The provider sent no code. Start again.",
        ));
    }
    let ready = state.sso.ready()?;
    let settings = &ready.settings;
    let provider = state.sso.provider(settings, None).await?;
    let exchange = Exchange {
        code: &finish.code,
        redirect_uri: &pending.redirect_uri,
        code_verifier: &finish.code_verifier,
    };
    let token = provider
        .exchange(settings, ready.secret.as_deref(), exchange)
        .await?;
    let claims = match provider.claims(settings, &token, &pending.nonce) {
        // The provider has new keys since the Hub read them.
        Err(TokenProblem::UnknownKey) => {
            let fresh = state.sso.provider(settings, Some(&provider)).await?;
            fresh.claims(settings, &token, &pending.nonce)
        }
        checked => checked,
    };
    let refused =
        |problem: TokenProblem| ApiError::forbidden(problem.sentence()).with_code("sso_refused");
    let claims = claims.map_err(refused)?;
    let who = identity(settings, &claims).ok_or_else(|| refused(TokenProblem::Malformed))?;
    // Settings that changed in the meantime count: the person starts again.
    if !state
        .sso
        .saved()
        .is_some_and(|now| Arc::ptr_eq(&now.settings, settings))
    {
        return Err(ApiError::conflict(
            "The settings of single sign-on have changed. Start again.",
        ));
    }
    let user = people::account_of(state, settings, &who).await?;
    Ok(user.id)
}

/// Exactly one of the addresses this Hub knows: the desktop app, the iPhone app, or the web
/// console on the address of this Hub that the browser itself is on.
fn is_allowed(redirect_uri: &str, headers: &HeaderMap) -> bool {
    if [DESKTOP_REDIRECT_URI, PHONE_REDIRECT_URI].contains(&redirect_uri) {
        return true;
    }
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let (Some(origin), Some(host)) = (text(header::ORIGIN), text(header::HOST)) else {
        return false;
    };
    origin == format!("https://{host}") && redirect_uri == format!("{origin}{WEB_REDIRECT_PATH}")
}

fn is_token(text: &str, length: std::ops::RangeInclusive<usize>) -> bool {
    length.contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a code goes to an address that belongs to somebody else.
    #[test]
    fn only_exact_redirect_addresses_are_allowed() {
        let mut headers = HeaderMap::new();
        let value = |text: &str| text.parse().expect("header");
        headers.insert(header::HOST, value("hub01.example.test:8443"));
        headers.insert(header::ORIGIN, value("https://hub01.example.test:8443"));
        for (address, fine) in [
            ("http://127.0.0.1:43821/oauth2redirect", true),
            ("com.labtether.mobile:/oauth2redirect", true),
            ("https://hub01.example.test:8443/auth/oidc/callback", true),
            ("http://127.0.0.1:43822/oauth2redirect", false),
            ("http://127.0.0.1:43821/oauth2redirect/x", false),
            ("http://127.0.0.1:43821@example.com/oauth2redirect", false),
            ("https://hub01.example.test/auth/oidc/callback", false),
            ("https://other.example.test/auth/oidc/callback", false),
        ] {
            assert_eq!(is_allowed(address, &headers), fine, "{address}");
        }
        headers.insert(header::ORIGIN, value("https://other.example.test"));
        let own = "https://hub01.example.test:8443/auth/oidc/callback";
        let other = "https://other.example.test/auth/oidc/callback";
        assert!(!is_allowed(own, &headers));
        assert!(!is_allowed(other, &headers));
    }
}
