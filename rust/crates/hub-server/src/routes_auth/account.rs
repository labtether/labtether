//! Self-service account deletion (`DELETE /api/v2/auth/account`) for App Store Guideline 5.1.1(v).

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;

use crate::browser::{clear_session_cookie_value, with_cookie};
use crate::http_util::{ApiError, no_store_json, read_optional_json_body};
use crate::sign_in_limit::Client;

use super::sessions::{Person, person};
use super::{AuthApiState, MAX_REQUEST_BYTES, auth_err, two_factor};

#[derive(Default, Deserialize)]
#[serde(default)]
struct DeleteAccountRequest {
    password: String,
}

/// `DELETE /api/v2/auth/account` — lets a signed-in user permanently delete their own account.
///
/// Password accounts must confirm their current password; OIDC-only accounts without a local
/// password may confirm with their active session. Refuses with `409 Conflict` when the caller
/// is the sole remaining active admin.
pub(super) async fn delete_own(
    State(state): State<AuthApiState>,
    client: Client,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let Person { user, .. } = person(&state, &headers)?;
    let req: DeleteAccountRequest = read_optional_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    if state.accounts.service().has_password(&user.id) {
        two_factor::check_password(&state, client, &user, req.password).await?;
    }
    let (deleted, key_ids) = state
        .accounts
        .delete_own_account(&user.id)
        .await
        .map_err(|err| auth_err(ApiError::new(err.status, err.message)))?;

    if let Some(cleanup) = &state.account_cleanup {
        if let Err(err) = cleanup
            .notifications
            .remove_phones_for_user(&deleted.id)
            .await
        {
            eprintln!(
                "labtether-hub: could not remove push phones for deleted user {}: {}",
                deleted.id,
                err.message()
            );
        }
        if let Err(err) = cleanup
            .parity
            .remove_live_activities_for_user(&deleted.id)
            .await
        {
            eprintln!(
                "labtether-hub: could not remove live activities for deleted user {}: {}",
                deleted.id,
                err.message()
            );
        }
        cleanup
            .fleet
            .disable_for_user(&deleted.id, &deleted.username)
            .await;
        for key_id in &key_ids {
            cleanup
                .fleet
                .disable_for_key(key_id, &deleted.username)
                .await;
        }
    }

    state
        .accounts
        .audit()
        .record_for(
            &deleted.username,
            "account.delete",
            &deleted.id,
            "applied",
            &deleted.username,
        )
        .await;

    let response = no_store_json(StatusCode::OK, json!({ "ok": true }));
    Ok(with_cookie(response, &clear_session_cookie_value()))
}
