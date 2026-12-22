//! Finds or adds the account of a person whom the provider vouches for.

use labtether_hub_core::auth::UserRecord;
use labtether_hub_core::auth::sso::Identity;
use labtether_hub_db::pg_auth::PgUserRow;
use labtether_hub_db::pg_sign_in::{PgSsoIdentityRow, PgSsoSettings};
use labtether_hub_db::unix_now;

use super::super::AuthApiState;
use super::super::two_factor::{not_saved, unavailable};
use crate::http_util::ApiError;

/// Stored instead of a password hash. It is none, so no password ever matches.
const NO_PASSWORD: &str = "sso:no-password";

pub(super) async fn account_of(
    state: &AuthApiState,
    settings: &PgSsoSettings,
    who: &Identity,
) -> Result<UserRecord, ApiError> {
    let _one_at_a_time = state.sso.changes.lock().await;
    let known = {
        let auth = state.accounts.service();
        // The first person must be able to sign in without the provider.
        if !auth.has_accounts().map_err(unavailable)? {
            return Err(ApiError::conflict(
                "This Hub has no owner yet. Create the first account with a password.",
            ));
        }
        auth.sso_user(&who.issuer, &who.subject)
    };
    match known {
        Some(user) if user.disabled => Err(refused("This account is disabled. Ask an admin.")),
        Some(user) => follow_role(state, user, who).await,
        None if settings.create_accounts => add(state, who).await,
        None => Err(refused(
            "There is no account on this Hub for you. Ask an admin.",
        )),
    }
}

fn refused(sentence: &str) -> ApiError {
    ApiError::forbidden(sentence).with_code("sso_refused")
}

/// Gives the account the role it has at the provider now. Open sessions follow at once.
async fn follow_role(
    state: &AuthApiState,
    user: UserRecord,
    who: &Identity,
) -> Result<UserRecord, ApiError> {
    if user.role == who.role {
        return Ok(user);
    }
    if let Some(pg) = &state.pg {
        let role = who.role.as_str();
        let saved = pg.auth.set_user_role(&user.id, role, unix_now()).await;
        saved.map_err(|err| not_saved(&err))?;
    }
    let changed = state.accounts.service().set_user_role(&user.id, who.role);
    let changed = changed.map_err(unavailable)?;
    let detail = format!("{} is now {}, as at the provider.", user.username, who.role);
    let audit = state.accounts.audit();
    audit
        .record_for(
            &user.username,
            "auth.user.role_changed",
            &user.id,
            "applied",
            &detail,
        )
        .await;
    Ok(changed)
}

async fn add(state: &AuthApiState, who: &Identity) -> Result<UserRecord, ApiError> {
    let user = {
        let auth = state.accounts.service();
        let user = auth.create_sso_user(&who.username, &who.display_name, who.role);
        user.map_err(unavailable)?
    };
    if let Some(pg) = &state.pg {
        let row = PgUserRow {
            id: user.id.clone(),
            username: user.username.clone(),
            display_name: user.display_name.clone(),
            role: user.role.as_str().to_owned(),
            password_hash: NO_PASSWORD.to_owned(),
            disabled: false,
            created_unix: user.created_unix,
            updated_unix: user.updated_unix,
        };
        let identity = PgSsoIdentityRow {
            issuer: who.issuer.clone(),
            subject: who.subject.clone(),
            user_id: user.id.clone(),
            created_unix: user.created_unix,
        };
        if let Err(err) = pg.auth.insert_sso_user(&row, &identity).await {
            let _ = state.accounts.service().remove_user(&user.id);
            return Err(not_saved(&err));
        }
    }
    let linked = state
        .accounts
        .service()
        .link_sso(&who.issuer, &who.subject, &user.id);
    linked.map_err(unavailable)?;
    let audit = state.accounts.audit();
    audit
        .record_for(
            &user.username,
            "auth.user.created",
            &user.id,
            "applied",
            &user.username,
        )
        .await;
    Ok(user)
}
