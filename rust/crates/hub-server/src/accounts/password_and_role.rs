//! Changes to an account that already exists: its password and its role.
//!
//! Each one holds [`Accounts::changes`] from its checks until it is saved. The database comes
//! first: what is only changed in memory comes back after a restart.

use axum::http::StatusCode;
use labtether_hub_core::auth::{AuthError, PasswordHash, Role, UserRecord, Verified};
use labtether_hub_db::unix_now;

use super::{AccountError, Accounts, not_saved};

const PASSWORD_AT_PROVIDER: &str =
    "This account signs in with single sign-on and has no password on this Hub.";

impl Accounts {
    /// Refuses an account that has no password because it signs in at a provider.
    pub(crate) fn ensure_password_here(&self, user_id: &str) -> Result<(), AccountError> {
        if self.service().uses_sso(user_id) {
            return Err(AccountError::conflict(PASSWORD_AT_PROVIDER));
        }
        Ok(())
    }

    /// Gives somebody who knew their password another one. Their other sign-ins end, the one
    /// with the hash `session` stays.
    pub(crate) async fn change_own_password(
        &self,
        known: &Verified,
        hash: PasswordHash,
        session: &str,
    ) -> Result<(), AccountError> {
        let user = &known.user;
        let _alone = self.changes.write().await;
        if !self.service().is_still_password(known) {
            return Err(AccountError::conflict(
                "Your password was changed somewhere else. Sign in again.",
            ));
        }
        self.save_password(&user.id, hash, Some(session)).await?;
        self.audit
            .record_for(
                &user.username,
                "auth.password.changed",
                &user.id,
                "applied",
                &user.username,
            )
            .await;
        Ok(())
    }

    /// Gives an account another password and ends all its sign-ins. Two-factor sign-in stays
    /// on, so a password that an admin knows is not enough to get in.
    pub(crate) async fn reset_password(
        &self,
        user_id: &str,
        hash: PasswordHash,
        actor: &str,
    ) -> Result<UserRecord, AccountError> {
        let _alone = self.changes.write().await;
        let user = self.service().user(user_id)?;
        self.ensure_password_here(user_id)?;
        self.save_password(user_id, hash, None).await?;
        self.audit
            .record_for(
                actor,
                "auth.user.password_reset",
                &user.id,
                "applied",
                &user.username,
            )
            .await;
        Ok(user)
    }

    async fn save_password(
        &self,
        user_id: &str,
        hash: PasswordHash,
        keep: Option<&str>,
    ) -> Result<(), AccountError> {
        let now = unix_now();
        if let Some(pg) = &self.pg {
            pg.auth
                .set_password(user_id, hash.as_str(), keep, now)
                .await
                .map_err(|err| not_saved("password", err))?;
        }
        self.service().set_password(user_id, hash, keep, now)?;
        Ok(())
    }

    /// Changes what an account may do. Its open sign-ins and API keys follow at once, because
    /// every request reads the role again.
    pub(crate) async fn change_role(
        &self,
        user_id: &str,
        role: Role,
        actor: &str,
    ) -> Result<UserRecord, AccountError> {
        let _alone = self.changes.write().await;
        let user = self.service().user(user_id)?;
        if self.service().uses_sso(user_id) {
            return Err(AccountError::conflict(
                "This account gets its role from single sign-on. Change it at the provider.",
            ));
        }
        if user.role == role {
            return Ok(user);
        }
        if role != Role::Admin {
            self.service().ensure_not_last_admin(user_id)?;
        }
        let detail = format!("{} is now {role}.", user.username);
        self.save_role(user_id, role, actor, &detail).await
    }

    /// Gives an account the role that its person has at the provider now.
    pub(crate) async fn follow_provider_role(
        &self,
        user: &UserRecord,
        role: Role,
    ) -> Result<UserRecord, AccountError> {
        let _alone = self.changes.write().await;
        let detail = format!("{} is now {role}, as at the provider.", user.username);
        self.save_role(&user.id, role, &user.username, &detail)
            .await
    }

    async fn save_role(
        &self,
        user_id: &str,
        role: Role,
        actor: &str,
        detail: &str,
    ) -> Result<UserRecord, AccountError> {
        if let Some(pg) = &self.pg {
            pg.auth
                .set_user_role(user_id, role.as_str(), unix_now())
                .await
                .map_err(|err| not_saved("role", err))?;
        }
        let changed = self.service().set_user_role(user_id, role)?;
        self.audit
            .record_for(actor, "auth.user.role_changed", user_id, "applied", detail)
            .await;
        Ok(changed)
    }

    /// Hashes a new password away from the request threads.
    pub(crate) async fn hash_password(password: String) -> Result<PasswordHash, AccountError> {
        tokio::task::spawn_blocking(move || labtether_hub_core::auth::hash_new_password(&password))
            .await
            .map_err(|_| AccountError::from(AuthError::CryptoFailed))?
            .map_err(AccountError::from)
    }
}

impl AccountError {
    fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }
}
