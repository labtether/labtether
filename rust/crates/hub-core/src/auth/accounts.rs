//! Account management for [`AuthService`]: the first admin, enable and disable, and loading
//! stored accounts, sessions, and API keys at start-up.

use labtether_hub_db::unix_now;

use super::service::{AuthState, StoredUser, generate_prefixed_id, normalize_username};
use super::{
    ApiKeyRecord, AuthError, AuthService, MIN_PASSWORD_CHARS, PasswordHash, Role, SessionRecord,
    UserRecord,
};

/// Builds an account record and hashes its password. This is slow, so call it outside the lock.
pub(super) fn new_stored_user(
    username: &str,
    display_name: &str,
    role: Role,
    password: &str,
) -> Result<StoredUser, AuthError> {
    let username = normalize_username(username)?;
    let display_name = match display_name.trim() {
        "" => username.clone(),
        name => name.to_owned(),
    };
    if !password.is_empty() && password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AuthError::InvalidPassword("use at least 8 characters"));
    }
    let password_hash = PasswordHash::hash_password(password)?;
    let now = unix_now();
    Ok(StoredUser {
        record: UserRecord {
            id: generate_prefixed_id("usr")?,
            username,
            display_name,
            role,
            disabled: false,
            created_unix: now,
            updated_unix: now,
        },
        password_hash: Some(password_hash),
    })
}

impl AuthState {
    pub(super) fn insert_new_user(&mut self, user: StoredUser) -> Result<UserRecord, AuthError> {
        let record = user.record.clone();
        if self.usernames.contains_key(&record.username) {
            return Err(AuthError::UsernameExists(record.username));
        }
        self.usernames
            .insert(record.username.clone(), record.id.clone());
        self.users.insert(record.id.clone(), user);
        Ok(record)
    }

    pub(super) fn other_admin_can_sign_in(&self, user_id: &str) -> bool {
        self.users.values().any(|user| {
            user.record.id != user_id
                && user.record.role == Role::Admin
                && !user.record.disabled
                && (user.password_hash.is_some()
                    || self.identities.values().any(|id| id == &user.record.id))
        })
    }
}

impl AuthService {
    /// Creates the first admin account, and only while no account can sign in.
    ///
    /// The check and the insert happen under one lock, so two requests cannot both succeed.
    pub fn create_first_admin(
        &self,
        username: &str,
        display_name: &str,
        password: &str,
    ) -> Result<UserRecord, AuthError> {
        if self.has_accounts()? {
            return Err(AuthError::AccountExists);
        }
        let mut user = new_stored_user(username, display_name, Role::Admin, password)?;
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        if guard.users.values().any(|u| u.password_hash.is_some()) {
            return Err(AuthError::AccountExists);
        }
        // An older Hub could store an account that never had a password. Give that one a password
        // instead of refusing its name.
        if let Some(existing) = guard.usernames.remove(&user.record.username) {
            if let Some(old) = guard.users.remove(&existing) {
                user.record.created_unix = old.record.created_unix;
            }
            user.record.id = existing;
        }
        guard.insert_new_user(user)
    }

    /// Returns whether any account with a password exists, enabled or not.
    pub fn has_accounts(&self) -> Result<bool, AuthError> {
        let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;
        Ok(guard.users.values().any(|u| u.password_hash.is_some()))
    }

    /// Returns whether this account has a local password hash.
    pub fn has_password(&self, user_id: &str) -> bool {
        self.inner.read().is_ok_and(|guard| {
            guard
                .users
                .get(user_id)
                .is_some_and(|u| u.password_hash.is_some())
        })
    }

    /// Returns whether this account has a password or belongs to a person at a provider.
    pub fn can_sign_in(&self, user_id: &str) -> bool {
        self.uses_sso(user_id) || self.has_password(user_id)
    }

    /// Refuses removal or disabling when `user_id` is the sole remaining active admin.
    pub fn ensure_not_last_admin(&self, user_id: &str) -> Result<(), AuthError> {
        let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;
        let role = guard
            .users
            .get(user_id)
            .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))?
            .record
            .role;
        if role == Role::Admin && !guard.other_admin_can_sign_in(user_id) {
            return Err(AuthError::LastAdmin);
        }
        Ok(())
    }

    /// Returns the encoded password hash so the account can be saved. Never the password.
    pub fn encoded_password_hash(&self, user_id: &str) -> Result<String, AuthError> {
        let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;
        guard
            .users
            .get(user_id)
            .and_then(|u| u.password_hash.as_ref())
            .map(|hash| hash.as_str().to_owned())
            .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))
    }

    /// Removes an account with its sessions and keys, for a new account that could not be saved.
    pub fn remove_user(&self, user_id: &str) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let removed = guard
            .users
            .remove(user_id)
            .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))?;
        guard.usernames.remove(&removed.record.username);
        guard.sessions.retain(|_, s| s.user_id != user_id);
        guard.api_keys.retain(|_, k| k.user_id != user_id);
        guard.two_factor.remove(user_id);
        guard.identities.retain(|_, id| id != user_id);
        Ok(())
    }

    /// Enables or disables an account. Disabling also revokes all its sessions.
    ///
    /// Fails with [`AuthError::LastAdmin`] when nobody else could manage the Hub afterwards.
    pub fn set_user_disabled(
        &self,
        user_id: &str,
        disabled: bool,
    ) -> Result<UserRecord, AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let role = guard
            .users
            .get(user_id)
            .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))?
            .record
            .role;
        if disabled && role == Role::Admin && !guard.other_admin_can_sign_in(user_id) {
            return Err(AuthError::LastAdmin);
        }
        let updated = {
            let user = guard
                .users
                .get_mut(user_id)
                .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))?;
            user.record.disabled = disabled;
            user.record.updated_unix = unix_now();
            user.record.clone()
        };
        if disabled {
            for session in guard.sessions.values_mut() {
                if session.user_id == user_id {
                    session.revoked = true;
                }
            }
        }
        Ok(updated)
    }

    /// Loads a stored account. A value that is not a password hash leaves it unable to sign in.
    pub fn import_user_with_hash(
        &self,
        record: UserRecord,
        encoded_password_hash: &str,
    ) -> Result<(), AuthError> {
        let password_hash = PasswordHash::parse(encoded_password_hash).ok();
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        guard
            .usernames
            .insert(record.username.clone(), record.id.clone());
        guard.users.insert(
            record.id.clone(),
            StoredUser {
                record,
                password_hash,
            },
        );
        Ok(())
    }

    /// Loads a stored session.
    pub fn import_session(&self, session: SessionRecord) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        guard.sessions.insert(session.token_hash.clone(), session);
        Ok(())
    }

    /// Loads a stored API key.
    pub fn import_api_key(&self, record: ApiKeyRecord) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        guard.api_keys.insert(record.id.clone(), record);
        Ok(())
    }

    /// Removes an API key record, for a new key that could not be saved.
    pub fn remove_api_key(&self, key_id: &str) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        guard
            .api_keys
            .remove(key_id)
            .map(|_| ())
            .ok_or_else(|| AuthError::ApiKeyNotFound(key_id.to_owned()))
    }
}
