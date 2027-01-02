//! Accounts and API keys: rules in [`AuthService`], rows in PostgreSQL, one audit log.

mod password_and_role;

use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use axum::http::StatusCode;
use labtether_hub_core::auth::{
    ApiKeyRecord, AuthError, AuthService, HUB_KEY_OWNER_ID, Role, SessionRecord, UserRecord,
};
use labtether_hub_db::pg_auth::{PgApiKeyRow, PgUserRow};
use labtether_hub_db::unix_now;
use tokio::sync::{RwLock as AsyncRwLock, RwLockReadGuard as AsyncRwLockReadGuard};

use crate::access;
use crate::audit_log::AuditLog;
use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;
use crate::routes_auth::AuthKind;

/// Why an account or key request was refused, with a sentence for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountError {
    pub status: StatusCode,
    pub message: String,
}

impl AccountError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub(crate) fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    /// Short code used by the admin routes next to the message.
    pub(crate) fn code(&self) -> &'static str {
        match self.status {
            StatusCode::BAD_REQUEST => "bad_request",
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::CONFLICT => "conflict",
            _ => "storage_error",
        }
    }
}

impl From<AccountError> for ApiError {
    fn from(refused: AccountError) -> Self {
        Self::new(refused.status, refused.message).with_no_store()
    }
}

impl From<AuthError> for AccountError {
    fn from(err: AuthError) -> Self {
        let (status, message) = match err {
            AuthError::InvalidUsername => (
                StatusCode::BAD_REQUEST,
                "Enter a username without spaces.".to_owned(),
            ),
            AuthError::InvalidPassword(why) => {
                (StatusCode::BAD_REQUEST, format!("Password: {why}."))
            }
            AuthError::InvalidKeyName => (
                StatusCode::BAD_REQUEST,
                "Enter a name for the key.".to_owned(),
            ),
            AuthError::InvalidScopes(why) => (StatusCode::BAD_REQUEST, format!("Scopes: {why}.")),
            AuthError::InvalidExpiry => (
                StatusCode::BAD_REQUEST,
                "The expiry must be in the future.".to_owned(),
            ),
            AuthError::UsernameExists(name) => (
                StatusCode::CONFLICT,
                format!("An account named {name} already exists."),
            ),
            AuthError::AccountExists => (
                StatusCode::CONFLICT,
                "An account already exists. Sign in with it instead.".to_owned(),
            ),
            AuthError::LastAdmin => (
                StatusCode::CONFLICT,
                "This is the only admin who can sign in. Add another admin first.".to_owned(),
            ),
            AuthError::UserNotFound(_) => (
                StatusCode::NOT_FOUND,
                "This account does not exist.".to_owned(),
            ),
            AuthError::ApiKeyNotFound(_) => (
                StatusCode::NOT_FOUND,
                "This API key does not exist.".to_owned(),
            ),
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "The Hub could not do this. Try again.".to_owned(),
            ),
        };
        Self { status, message }
    }
}

/// What a new account needs.
pub struct NewAccount {
    pub username: String,
    pub display_name: String,
    pub password: String,
    pub role: Role,
}

/// What a new API key needs.
pub struct NewKey {
    pub name: String,
    pub role: Role,
    pub scopes: Vec<String>,
    pub expires_unix: Option<i64>,
}

/// Creates, changes and loads accounts and API keys.
#[derive(Debug, Clone, Default)]
pub struct Accounts {
    auth: Arc<RwLock<AuthService>>,
    pg: Option<Arc<PgHubRepos>>,
    audit: AuditLog,
    /// One change at a time, so that two admins cannot demote each other. A sign-in shares it,
    /// so that none with the old password is saved after the new one ended them all.
    changes: Arc<AsyncRwLock<()>>,
}

impl Accounts {
    pub fn new(
        auth: Arc<RwLock<AuthService>>,
        pg: Option<Arc<PgHubRepos>>,
        audit: AuditLog,
    ) -> Self {
        Self {
            auth,
            pg,
            audit,
            changes: Arc::default(),
        }
    }

    pub fn audit(&self) -> &AuditLog {
        &self.audit
    }

    pub fn service(&self) -> RwLockReadGuard<'_, AuthService> {
        self.auth.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// No password, role or account changes while the answer is held. Do not take it twice.
    pub(crate) async fn hold_changes(&self) -> AsyncRwLockReadGuard<'_, ()> {
        self.changes.read().await
    }

    /// Creates the first admin, only while nobody can sign in.
    pub async fn create_first_admin(&self, new: NewAccount) -> Result<UserRecord, AccountError> {
        // Look first: hashing a password for nothing would let a caller keep the CPU busy.
        if self.service().has_accounts()? {
            return Err(AuthError::AccountExists.into());
        }
        let user = self
            .hashing(move |auth| {
                auth.create_first_admin(&new.username, &new.display_name, &new.password)
            })
            .await?;
        self.save_new_user(&user).await?;
        self.audit
            .record("auth.owner.created", &user.id, "applied", &user.username)
            .await;
        Ok(user)
    }

    pub async fn create_user(&self, new: NewAccount) -> Result<UserRecord, AccountError> {
        let user = self
            .hashing(move |auth| {
                auth.create_user(&new.username, &new.display_name, new.role, &new.password)
            })
            .await?;
        self.save_new_user(&user).await?;
        self.audit
            .record("auth.user.created", &user.id, "applied", &user.username)
            .await;
        Ok(user)
    }

    /// Enables or disables an account. Disabling takes effect before anything is saved.
    pub async fn set_user_disabled(
        &self,
        user_id: &str,
        disabled: bool,
    ) -> Result<UserRecord, AccountError> {
        let _alone = self.changes.write().await;
        let user = self.service().set_user_disabled(user_id, disabled)?;
        if let Some(pg) = &self.pg
            && let Err(err) = pg
                .auth
                .set_user_disabled(user_id, disabled, user.updated_unix)
                .await
        {
            if !disabled {
                let _ = self.service().set_user_disabled(user_id, true);
            }
            return Err(not_saved("account change", err));
        }
        let action = if disabled {
            "auth.user.disabled"
        } else {
            "auth.user.enabled"
        };
        self.audit
            .record(action, &user.id, "applied", &user.username)
            .await;
        Ok(user)
    }

    /// Permanently deletes `user_id` together with all sessions, API keys, two-factor
    /// settings, and SSO identities. Refuses with `409 Conflict` when `user_id` is the
    /// sole remaining active admin. Returns `(deleted_user, revoked_api_key_ids)`.
    pub async fn delete_own_account(
        &self,
        user_id: &str,
    ) -> Result<(UserRecord, Vec<String>), AccountError> {
        let _alone = self.changes.write().await;
        let (user, key_ids) = {
            let service = self.service();
            service.ensure_not_last_admin(user_id)?;
            let user = service.user(user_id)?;
            let key_ids = service
                .list_api_keys(Some(user_id))?
                .into_iter()
                .map(|key| key.id)
                .collect();
            (user, key_ids)
        };
        if let Some(pg) = &self.pg {
            pg.auth
                .delete_user(user_id)
                .await
                .map_err(|err| not_saved("account deletion", err))?;
        }
        self.service().remove_user(user_id)?;
        Ok((user, key_ids))
    }

    /// Creates an API key and returns its secret, which is not stored anywhere.
    pub async fn create_key(&self, new: NewKey) -> Result<(String, ApiKeyRecord), AccountError> {
        let owner = access::current()
            .filter(|caller| caller.kind != AuthKind::ApiToken)
            .map_or_else(|| HUB_KEY_OWNER_ID.to_owned(), |caller| caller.id);
        let (secret, key) = self.service().create_api_key(
            &owner,
            &new.name,
            new.role,
            new.scopes,
            new.expires_unix,
        )?;
        if let Some(pg) = &self.pg
            && let Err(err) = save_key(pg, &key).await
        {
            let _ = self.service().remove_api_key(&key.id);
            return Err(not_saved("API key", err));
        }
        self.audit
            .record("api_key.created", &key.id, "applied", &key.name)
            .await;
        Ok((secret, key))
    }

    /// Stops an API key at once, then deletes it.
    pub async fn delete_key(&self, key_id: &str) -> Result<(), AccountError> {
        let name = self
            .service()
            .list_api_keys(None)?
            .into_iter()
            .find(|key| key.id == key_id)
            .map(|key| key.name)
            .ok_or_else(|| AuthError::ApiKeyNotFound(key_id.to_owned()))?;
        self.service().revoke_api_key(key_id)?;
        if let Some(pg) = &self.pg {
            pg.auth
                .delete_api_key(key_id)
                .await
                .map_err(|err| not_saved("API key removal", err))?;
        }
        let _ = self.service().remove_api_key(key_id);
        self.audit
            .record("api_key.deleted", key_id, "applied", &name)
            .await;
        Ok(())
    }

    /// Loads accounts, open sessions and API keys.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let users = pg
            .auth
            .list_users()
            .await
            .map_err(|err| format!("hydrate users: {err}"))?;
        let sessions = pg
            .auth
            .list_active_sessions(unix_now())
            .await
            .map_err(|err| format!("hydrate sessions: {err}"))?;
        let keys = pg
            .auth
            .list_api_keys()
            .await
            .map_err(|err| format!("hydrate api keys: {err}"))?;
        let two_factor = pg.auth.list_two_factor().await;
        let two_factor = two_factor.map_err(|err| format!("hydrate two-factor sign-in: {err}"))?;
        let identities = pg.auth.list_sso_identities().await;
        let identities = identities.map_err(|err| format!("hydrate single sign-on: {err}"))?;

        let auth = self.service();
        for row in two_factor {
            auth.put_two_factor(row)
                .map_err(|err| format!("hydrate two-factor sign-in: {err}"))?;
        }
        for who in identities {
            auth.link_sso(&who.issuer, &who.subject, &who.user_id)
                .map_err(|err| format!("hydrate single sign-on: {err}"))?;
        }
        for user in users.into_iter().filter(|user| user.id != HUB_KEY_OWNER_ID) {
            let record = UserRecord {
                id: user.id,
                username: user.username,
                display_name: user.display_name,
                role: Role::parse(&user.role).unwrap_or(Role::Viewer),
                disabled: user.disabled,
                created_unix: user.created_unix,
                updated_unix: user.updated_unix,
            };
            auth.import_user_with_hash(record, &user.password_hash)
                .map_err(|err| format!("hydrate user: {err}"))?;
        }
        for session in sessions {
            auth.import_session(SessionRecord {
                token_hash: session.token_hash,
                user_id: session.user_id,
                created_unix: session.created_unix,
                expires_unix: session.expires_unix,
                revoked: session.revoked,
            })
            .map_err(|err| format!("hydrate session: {err}"))?;
        }
        for key in keys {
            // A key without a role was made by an older Hub, which kept no usable secret for it.
            let role = key.role.as_deref().and_then(Role::parse);
            auth.import_api_key(ApiKeyRecord {
                id: key.id,
                user_id: key.user_id,
                name: key.name,
                role: role.unwrap_or(Role::Viewer),
                key_prefix: key.key_prefix,
                key_hash: key.key_hash,
                scopes: key.scopes,
                created_unix: key.created_unix,
                last_used_unix: key.last_used_unix,
                expires_unix: key.expires_unix,
                revoked: key.revoked || role.is_none(),
            })
            .map_err(|err| format!("hydrate api key: {err}"))?;
        }
        Ok(())
    }

    /// Runs password hashing away from the request threads.
    async fn hashing<F>(&self, work: F) -> Result<UserRecord, AccountError>
    where
        F: FnOnce(&AuthService) -> Result<UserRecord, AuthError> + Send + 'static,
    {
        let auth = Arc::clone(&self.auth);
        tokio::task::spawn_blocking(move || {
            work(&auth.read().unwrap_or_else(PoisonError::into_inner))
        })
        .await
        .map_err(|_| AccountError::from(AuthError::CryptoFailed))?
        .map_err(AccountError::from)
    }

    async fn save_new_user(&self, user: &UserRecord) -> Result<(), AccountError> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let password_hash = self.service().encoded_password_hash(&user.id)?;
        let row = PgUserRow {
            id: user.id.clone(),
            username: user.username.clone(),
            display_name: user.display_name.clone(),
            role: user.role.as_str().to_owned(),
            password_hash,
            disabled: user.disabled,
            created_unix: user.created_unix,
            updated_unix: user.updated_unix,
        };
        if let Err(err) = pg.auth.upsert_user(&row).await {
            let _ = self.service().remove_user(&user.id);
            return Err(not_saved("account", err));
        }
        Ok(())
    }
}

async fn save_key(pg: &PgHubRepos, key: &ApiKeyRecord) -> Result<(), String> {
    if key.user_id == HUB_KEY_OWNER_ID {
        save_hub_key_owner(pg, key.created_unix).await?;
    }
    pg.auth
        .insert_api_key(&PgApiKeyRow {
            id: key.id.clone(),
            user_id: key.user_id.clone(),
            name: key.name.clone(),
            key_prefix: key.key_prefix.clone(),
            key_hash: key.key_hash.clone(),
            scopes: key.scopes.clone(),
            role: Some(key.role.as_str().to_owned()),
            created_unix: key.created_unix,
            last_used_unix: None,
            expires_unix: key.expires_unix,
            revoked: false,
        })
        .await
        .map_err(|err| err.to_string())
}

/// Keys made with the Hub API token belong to a row that nobody can sign in with.
async fn save_hub_key_owner(pg: &PgHubRepos, now: i64) -> Result<(), String> {
    let known = pg
        .auth
        .get_user_by_id(HUB_KEY_OWNER_ID)
        .await
        .map_err(|err| err.to_string())?;
    if known.is_some() {
        return Ok(());
    }
    pg.auth
        .insert_user(&PgUserRow {
            id: HUB_KEY_OWNER_ID.to_owned(),
            username: "system-admin".to_owned(),
            display_name: "System Admin".to_owned(),
            role: "admin".to_owned(),
            password_hash: "system:disabled".to_owned(),
            disabled: true,
            created_unix: now,
            updated_unix: now,
        })
        .await
        .map_err(|err| err.to_string())
}

fn not_saved(what: &str, err: impl std::fmt::Display) -> AccountError {
    eprintln!("labtether-hub: {what} not saved: {err}");
    AccountError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The Hub could not save this. Try again.",
    )
}
