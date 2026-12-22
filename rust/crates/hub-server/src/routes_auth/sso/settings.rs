//! The settings of single sign-on: read, test and save. Only a full admin gets here.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use labtether_client_core::sso::{
    DESKTOP_REDIRECT_URI, PHONE_REDIRECT_URI, SaveSso, SsoSettings, SsoTest,
};
use labtether_hub_core::auth::sso::{DEFAULT_DISPLAY_NAME, DEFAULT_ROLE_CLAIM, checked};
use labtether_hub_db::pg_sign_in::{Json, PgSsoSettings, SSO_SCOPE, SSO_SECRET, SecretChange};
use labtether_hub_db::unix_now;
use labtether_pq_crypto::root_cert_store_from_pem;

use super::provider::Provider;
use super::{Saved, SingleSignOn};
use crate::http_util::{ApiError, no_store_json, read_json_body};
use crate::routes_auth::two_factor::not_saved;
use crate::routes_auth::{AuthApiState, MAX_REQUEST_BYTES, require_admin};

/// `GET /api/v2/settings/oidc`
pub(super) async fn read(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    Ok(no_store_json(StatusCode::OK, answer(&state.sso)))
}

/// `POST /api/v2/settings/oidc/test`
pub(super) async fn test(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    let typed: SaveSso = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let settings = requested(&typed)?;
    let secret = match typed.client_secret {
        Some(secret) => Some(secret.trim().to_owned()).filter(|secret| !secret.is_empty()),
        None => match state.sso.saved() {
            Some(saved) if same_client(&saved, &settings) => state.sso.open_secret(&saved)?,
            Some(saved) if saved.sealed_secret.is_some() => return Err(secret_again()),
            _ => None,
        },
    };
    let result = async {
        let provider = Provider::read(&settings).await?;
        provider
            .check_client(&settings, secret.as_deref(), DESKTOP_REDIRECT_URI)
            .await
    };
    let error = result.await.err().map(|problem| problem.sentence);
    let answer = SsoTest {
        ok: error.is_none(),
        error,
    };
    Ok(no_store_json(StatusCode::OK, answer))
}

/// `PUT /api/v2/settings/oidc`
pub(super) async fn save(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    let typed: SaveSso = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let settings = requested(&typed)?;
    let _one_at_a_time = state.sso.changes.lock().await;
    let before = state.sso.saved();
    let old_secret = before
        .as_ref()
        .and_then(|saved| saved.sealed_secret.clone());
    let typed_secret = typed.client_secret.as_deref().map(str::trim);
    let sealed_secret = match typed_secret {
        Some("") => None,
        Some(secret) => {
            let sealed = state.sso.key.get().seal(SSO_SCOPE, SSO_SECRET, secret);
            Some(sealed.map_err(ApiError::conflict)?)
        }
        None if old_secret.is_some()
            && !before
                .as_ref()
                .is_some_and(|old| same_client(old, &settings)) =>
        {
            return Err(secret_again());
        }
        None => old_secret,
    };
    if let Some(pg) = &state.pg {
        let change = match (typed_secret, &sealed_secret) {
            (None, _) => SecretChange::Keep,
            (Some(_), Some(sealed)) => SecretChange::Set(sealed),
            (Some(_), None) => SecretChange::Remove,
        };
        let saved = pg.auth.save_sso_settings(&settings, change).await;
        saved.map_err(|err| not_saved(&err))?;
    }
    let detail = match &before {
        Some(before) => changes(&before.settings, &settings, typed_secret.is_some()),
        None => format!("Provider {}.", settings.issuer),
    };
    let on = if settings.enabled { "On." } else { "Off." };
    state.sso.put(Some(Saved {
        settings: Arc::new(settings),
        sealed_secret,
    }));
    state.sso.pending().clear();
    let audit = state.accounts.audit();
    audit
        .record("auth.sso.changed", "", "applied", &format!("{on} {detail}"))
        .await;
    Ok(no_store_json(StatusCode::OK, answer(&state.sso)))
}

/// The saved client secret must not go to a provider it was not made for.
fn same_client(saved: &Saved, settings: &PgSsoSettings) -> bool {
    saved.settings.issuer == settings.issuer && saved.settings.client_id == settings.client_id
}

fn secret_again() -> ApiError {
    ApiError::bad_request(
        "Enter the client secret again, because the issuer or the client ID is another one.",
    )
}

fn requested(typed: &SaveSso) -> Result<PgSsoSettings, ApiError> {
    let ca_cert_pem = typed.ca_cert_pem.as_deref().map(str::trim);
    let ca_cert_pem = ca_cert_pem.filter(|pem| !pem.is_empty());
    if let Some(pem) = ca_cert_pem {
        root_cert_store_from_pem(pem.as_bytes())
            .map_err(|_| ApiError::bad_request("The CA certificate is not a PEM file."))?;
    }
    if typed.client_secret.as_ref().is_some_and(|s| s.len() > 1024) {
        return Err(ApiError::bad_request("The client secret is too long."));
    }
    checked(PgSsoSettings {
        enabled: typed.enabled,
        display_name: typed.display_name.clone(),
        issuer: typed.issuer_url.clone(),
        client_id: typed.client_id.clone(),
        scopes: Json(typed.scopes.clone()),
        role_claim: typed.role_claim.clone(),
        admin_values: Json(typed.admin_role_values.clone()),
        operator_values: Json(typed.operator_role_values.clone()),
        default_role: typed.default_role.clone(),
        create_accounts: typed.auto_provision,
        ca_cert_pem: ca_cert_pem.map(str::to_owned),
        updated_unix: unix_now(),
    })
    .map_err(ApiError::bad_request)
}

/// Names what changed, without any value that a secret could be in.
fn changes(old: &PgSsoSettings, new: &PgSsoSettings, secret: bool) -> String {
    let changed = [
        ("name", old.display_name != new.display_name),
        ("issuer", old.issuer != new.issuer),
        ("client ID", old.client_id != new.client_id),
        ("client secret", secret),
        ("scopes", old.scopes != new.scopes),
        ("role claim", old.role_claim != new.role_claim),
        ("admin values", old.admin_values != new.admin_values),
        (
            "operator values",
            old.operator_values != new.operator_values,
        ),
        ("default role", old.default_role != new.default_role),
        ("new accounts", old.create_accounts != new.create_accounts),
        ("CA certificate", old.ca_cert_pem != new.ca_cert_pem),
    ];
    let changed = changed.iter().filter(|(_, changed)| *changed);
    let names: Vec<&str> = changed.map(|(name, _)| *name).collect();
    if names.is_empty() {
        return "Nothing else changed.".to_owned();
    }
    format!("Changed: {}.", names.join(", "))
}

fn answer(sso: &SingleSignOn) -> SsoSettings {
    let redirect_uris = vec![
        DESKTOP_REDIRECT_URI.to_owned(),
        PHONE_REDIRECT_URI.to_owned(),
    ];
    let Some(saved) = sso.saved() else {
        return SsoSettings {
            display_name: DEFAULT_DISPLAY_NAME.to_owned(),
            scopes: ["openid", "profile", "email"].map(str::to_owned).to_vec(),
            role_claim: DEFAULT_ROLE_CLAIM.to_owned(),
            operator_role_values: vec!["operator".to_owned()],
            default_role: "viewer".to_owned(),
            auto_provision: true,
            redirect_uris,
            ..SsoSettings::default()
        };
    };
    let problem = sso.open_secret(&saved).err();
    let settings = &saved.settings;
    SsoSettings {
        enabled: settings.enabled,
        display_name: settings.display_name.clone(),
        issuer_url: settings.issuer.clone(),
        client_id: settings.client_id.clone(),
        client_secret_configured: saved.sealed_secret.is_some(),
        scopes: settings.scopes.0.clone(),
        role_claim: settings.role_claim.clone(),
        admin_role_values: settings.admin_values.0.clone(),
        operator_role_values: settings.operator_values.0.clone(),
        default_role: settings.default_role.clone(),
        auto_provision: settings.create_accounts,
        ca_cert_pem: settings.ca_cert_pem.clone(),
        redirect_uris,
        problem: problem.map(|problem| problem.message().to_owned()),
    }
}
