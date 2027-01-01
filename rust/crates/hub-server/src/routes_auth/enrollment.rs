//! Enrollment tokens and agent certificates: create, list, use and revoke.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use labtether_hub_core::secrets::{DeviceCredentialRecord, SecretsError};
use labtether_hub_db::unix_now;

use super::models::{
    CreateEnrollmentTokenRequest, CreateEnrollmentTokenResponse, EnrollAgentRequest,
    EnrollmentTokenSummary,
};
use super::{
    AuthApiState, DEFAULT_CERT_TTL_SECS, DEFAULT_ENROLLMENT_TTL_SECS, MAX_ENROLLMENT_TTL_SECS,
    MAX_REQUEST_BYTES, auth_err, pg_sync, require_admin, sha256_hex,
};
use crate::http_util::{ApiError, no_store_json, read_json_body};
use crate::sign_in_limit::Client;

pub(super) async fn create_enrollment_token(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let caller = require_admin(&state, &headers)?;
    let req: CreateEnrollmentTokenRequest = read_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    let ttl_secs = match req.ttl_seconds {
        None => DEFAULT_ENROLLMENT_TTL_SECS,
        Some(secs) if secs <= 0 => {
            return Err(auth_err(ApiError::bad_request(
                "ttl_seconds must be greater than zero",
            )));
        }
        Some(secs) if secs > MAX_ENROLLMENT_TTL_SECS => {
            return Err(auth_err(ApiError::bad_request(format!(
                "ttl_seconds must not exceed {MAX_ENROLLMENT_TTL_SECS}"
            ))));
        }
        Some(secs) => secs,
    };
    let (token, record) = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard
            .issue_token_for(
                &req.label,
                &caller.name,
                ttl_secs,
                unix_now(),
                req.asset_id.as_deref(),
            )
            .map_err(map_secrets_error)?
    };
    if let Some(pg) = &state.pg
        && let Err(err) = pg_sync::persist_enrollment_token(pg, &record).await
    {
        if let Ok(guard) = state.enrollment.write() {
            let _ = guard.revoke_token(&record.id, unix_now());
        }
        return Err(not_saved("enrollment token", err));
    }
    let audit = state.accounts.audit();
    audit
        .record(
            "enrollment.token.created",
            &record.id,
            "applied",
            &record.label,
        )
        .await;
    Ok(no_store_json(
        StatusCode::CREATED,
        CreateEnrollmentTokenResponse {
            id: record.id,
            token,
            label: record.label,
            expires_unix: record.expires_unix,
            asset_id: record.asset_id,
        },
    ))
}

pub(super) async fn list_enrollment_tokens(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    let now = unix_now();
    let tokens: Vec<EnrollmentTokenSummary> = {
        let guard = state
            .enrollment
            .read()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard
            .list_tokens()
            .into_iter()
            .map(|record| EnrollmentTokenSummary::at(record, now))
            .collect()
    };
    Ok(no_store_json(StatusCode::OK, tokens))
}

pub(super) async fn revoke_enrollment_token(
    State(state): State<AuthApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    let now = unix_now();
    let record = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard.revoke_token(&id, now).map_err(map_secrets_error)?
    };
    if let (Some(agents), Some(device)) = (&state.agents, &record.used_by_asset_id) {
        agents.unregister_session(device);
    }
    if let Some(pg) = &state.pg {
        pg.secrets
            .revoke_credentials_of_token(&record.id, now)
            .await
            .map_err(|err| not_saved("token revocation", err))?;
        pg.secrets
            .revoke_enrollment_token(&record.id)
            .await
            .map_err(|err| not_saved("token revocation", err))?;
    }
    let audit = state.accounts.audit();
    audit
        .record(
            "enrollment.token.revoked",
            &record.id,
            "applied",
            &record.label,
        )
        .await;
    Ok(no_store_json(
        StatusCode::OK,
        EnrollmentTokenSummary::at(record, now),
    ))
}

pub(super) async fn enroll_agent(
    State(state): State<AuthApiState>,
    client: Client,
    body: Body,
) -> Result<Response, ApiError> {
    let req: EnrollAgentRequest = read_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    state.limit.token(client)?;
    let now = unix_now();
    let not_before = req.not_before_unix.unwrap_or(now);
    let not_after = req
        .not_after_unix
        .unwrap_or_else(|| now.saturating_add(DEFAULT_CERT_TTL_SECS));
    let redeemed = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard.redeem_token(
            &req.enrollment_token,
            &req.asset_id,
            &req.fingerprint_sha256,
            &req.subject,
            not_before,
            not_after,
            now,
        )
    };
    if matches!(redeemed, Err(SecretsError::InvalidToken)) {
        state.limit.wrong_token(client, &req.enrollment_token).await;
    }
    let cert = redeemed.map_err(map_secrets_error)?;
    if let Some(pg) = &state.pg {
        let token_hash = sha256_hex(&req.enrollment_token);
        pg.secrets
            .redeem_enrollment_token_and_upsert_cert(
                &token_hash,
                &cert.asset_id,
                &cert.fingerprint_sha256,
                &cert.subject,
                cert.not_before_unix,
                cert.not_after_unix,
                now,
            )
            .await
            .map_err(|err| not_saved("enrollment", err))?;
    }
    let audit = state.accounts.audit();
    audit
        .record_for(
            &cert.asset_id,
            "agent.enrolled",
            &cert.asset_id,
            "applied",
            "",
        )
        .await;
    Ok(no_store_json(StatusCode::CREATED, cert))
}

pub(super) async fn list_certs(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    let certs = {
        let guard = state
            .enrollment
            .read()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard.list_certificates()
    };
    Ok(no_store_json(StatusCode::OK, certs))
}

pub(super) async fn revoke_cert(
    State(state): State<AuthApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    let now = unix_now();
    let cert = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard
            .revoke_agent_cert(&asset_id, now)
            .map_err(map_secrets_error)?
    };
    // A device without a credential of its own has nothing more to revoke.
    let _ = revoke_credentials(&state, &cert.asset_id, now).await?;
    if let Some(agents) = &state.agents {
        agents.unregister_session(&cert.asset_id);
    }
    if let Some(pg) = &state.pg {
        pg.secrets
            .revoke_agent_cert(&cert.asset_id, now)
            .await
            .map_err(|err| not_saved("certificate revocation", err))?;
    }
    let audit = state.accounts.audit();
    audit
        .record("agent.cert.revoked", &cert.asset_id, "applied", "")
        .await;
    Ok(no_store_json(StatusCode::OK, cert))
}

pub(super) async fn list_devices(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    let mut devices = {
        let guard = state
            .enrollment
            .read()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard.list_devices()
    };
    // What shuts a removed device out stays, but the device is in no list any more.
    let store = state.account_cleanup.as_ref().map(|hub| hub.fleet.store());
    if let Some(store) = store.flatten() {
        let known = store.list_assets().await.map_err(|err| {
            eprintln!("labtether-hub: devices not read: {err}");
            auth_err(ApiError::internal("The Hub could not read its database."))
        })?;
        devices.retain(|device| {
            !device.revoked || known.iter().any(|asset| asset.asset_id == device.asset_id)
        });
    }
    Ok(no_store_json(StatusCode::OK, devices))
}

/// Takes a device's access away and closes its connection.
pub(super) async fn revoke_device(
    State(state): State<AuthApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    let Some(record) = revoke_credentials(&state, &asset_id, unix_now()).await? else {
        return Err(auth_err(ApiError::not_found(
            "This device has no credential of its own.",
        )));
    };
    let audit = state.accounts.audit();
    audit
        .record("agent.credential.revoked", &record.asset_id, "applied", "")
        .await;
    Ok(no_store_json(StatusCode::OK, record))
}

async fn revoke_credentials(
    state: &AuthApiState,
    asset_id: &str,
    now: i64,
) -> Result<Option<DeviceCredentialRecord>, ApiError> {
    let revoked = {
        let guard = state
            .enrollment
            .read()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard.revoke_device(asset_id, now)
    };
    let record = match revoked {
        Ok(record) => record,
        Err(SecretsError::NotFound(_)) => return Ok(None),
        Err(err) => return Err(map_secrets_error(err)),
    };
    if let Some(agents) = &state.agents {
        agents.unregister_session(&record.asset_id);
    }
    if let Some(pg) = &state.pg {
        pg.secrets
            .revoke_device_credentials(&record.asset_id, now)
            .await
            .map_err(|err| not_saved("device revocation", err))?;
    }
    Ok(Some(record))
}

fn not_saved(what: &str, err: impl std::fmt::Display) -> ApiError {
    eprintln!("labtether-hub: {what} not saved: {err}");
    auth_err(ApiError::internal(
        "The Hub could not save this. Try again.",
    ))
}

fn map_secrets_error(err: SecretsError) -> ApiError {
    let status = match err {
        SecretsError::InvalidInput(_)
        | SecretsError::InvalidFingerprint
        | SecretsError::InvalidCertificateWindow => StatusCode::BAD_REQUEST,
        SecretsError::NotFound(_) => StatusCode::NOT_FOUND,
        SecretsError::InvalidToken
        | SecretsError::TokenExpired
        | SecretsError::TokenRevoked
        | SecretsError::FingerprintMismatch
        | SecretsError::CertificateRevoked
        | SecretsError::DeviceRevoked
        | SecretsError::CertificateNotYetValid
        | SecretsError::CertificateExpired => StatusCode::UNAUTHORIZED,
        SecretsError::TokenAlreadyUsed
        | SecretsError::TokenOfOtherDevice
        | SecretsError::CredentialOfOtherDevice
        | SecretsError::DeviceExists(_)
        | SecretsError::DuplicateFingerprint => StatusCode::CONFLICT,
        SecretsError::Crypto(_)
        | SecretsError::RandomGenerationFailed
        | SecretsError::VersionOverflow
        | SecretsError::TimestampOverflow
        | SecretsError::LockPoisoned => StatusCode::INTERNAL_SERVER_ERROR,
    };
    auth_err(ApiError::new(status, err.to_string()))
}
