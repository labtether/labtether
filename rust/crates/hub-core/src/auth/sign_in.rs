//! The steps of a sign-in, what a second step needs, and the sessions that come out of it.

use aws_lc_rs::rand;
use data_encoding::BASE64URL_NOPAD;
use labtether_hub_db::pg_sign_in::PgTwoFactorRow;
use labtether_hub_db::unix_now;

use super::password::{MAX_PASSWORD_LEN, verify_dummy_password};
use super::service::{
    AuthState, StoredUser, generate_prefixed_id, hash_secret_hex, normalize_username,
};
use super::{AuthError, AuthService, PasswordHash, Role, SessionRecord, UserRecord};

const SESSION_TOKEN_BYTES: usize = 32;

impl AuthState {
    fn end_sessions(&mut self, user_id: &str, keep: Option<&str>) {
        for session in self.sessions.values_mut() {
            if session.user_id == user_id && Some(session.token_hash.as_str()) != keep {
                session.revoked = true;
            }
        }
    }
}

/// Somebody whose password was right, and the hash it was checked against.
#[derive(Debug, Clone)]
pub struct Verified {
    pub user: UserRecord,
    hash: PasswordHash,
}

impl AuthService {
    /// Checks a name and password. It does not sign the person in.
    pub fn verify_password(&self, username: &str, password: &str) -> Result<Verified, AuthError> {
        // No password has such a length, so say so before the name can make a difference.
        if password.is_empty() || password.len() > MAX_PASSWORD_LEN {
            return Err(AuthError::InvalidCredentials);
        }
        let normalized = username.trim().to_ascii_lowercase();
        let password_hash = {
            let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;
            let id = guard.usernames.get(&normalized);
            let user = id.and_then(|id| guard.users.get(id));
            user.and_then(|user| Some((user.record.id.clone(), user.password_hash.clone()?)))
        };
        let Some((user_id, password_hash)) = password_hash else {
            let _ = verify_dummy_password(password);
            return Err(AuthError::InvalidCredentials);
        };
        if !password_hash.verify_password(password) {
            return Err(AuthError::InvalidCredentials);
        }
        let user = self.user(&user_id)?;
        if user.disabled {
            return Err(AuthError::UserDisabled);
        }
        Ok(Verified {
            user,
            hash: password_hash,
        })
    }

    /// Whether the password that was checked is still the password of this account. Checking
    /// one takes a while, and somebody can change it in that time.
    pub fn is_still_password(&self, known: &Verified) -> bool {
        self.inner.read().is_ok_and(|guard| {
            let user = guard.users.get(&known.user.id);
            user.and_then(|user| user.password_hash.as_ref()) == Some(&known.hash)
        })
    }

    /// Gives an account another password and ends its sessions, except the one with the hash
    /// `keep`. Two-factor sign-in stays as it is.
    pub fn set_password(
        &self,
        user_id: &str,
        hash: PasswordHash,
        keep: Option<&str>,
        now: i64,
    ) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let user = guard
            .users
            .get_mut(user_id)
            .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))?;
        user.password_hash = Some(hash);
        user.record.updated_unix = now;
        guard.end_sessions(user_id, keep);
        Ok(())
    }

    /// Signs a person in who passed every step.
    ///
    /// Returns `(plaintext_token, session_record)`. Only the SHA-256 hash is stored.
    pub fn issue_session(
        &self,
        user_id: &str,
        ttl_secs: i64,
    ) -> Result<(String, SessionRecord), AuthError> {
        let mut token_bytes = [0_u8; SESSION_TOKEN_BYTES];
        rand::fill(&mut token_bytes).map_err(|_| AuthError::CryptoFailed)?;
        let token = BASE64URL_NOPAD.encode(&token_bytes);
        let now = unix_now();
        let session = SessionRecord {
            token_hash: hash_secret_hex(&token),
            user_id: user_id.to_owned(),
            created_unix: now,
            expires_unix: now
                .checked_add(ttl_secs)
                .ok_or(AuthError::InvalidDuration)?,
            revoked: false,
        };
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let user = guard
            .users
            .get(user_id)
            .ok_or(AuthError::InvalidCredentials)?;
        if user.record.disabled {
            return Err(AuthError::UserDisabled);
        }
        guard
            .sessions
            .insert(session.token_hash.clone(), session.clone());
        Ok((token, session))
    }

    pub fn user(&self, user_id: &str) -> Result<UserRecord, AuthError> {
        let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;
        let user = guard.users.get(user_id);
        user.map(|user| user.record.clone())
            .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))
    }

    /// Lists the sessions of a user that still work, newest first.
    pub fn list_sessions(&self, user_id: &str) -> Result<Vec<SessionRecord>, AuthError> {
        let now = unix_now();
        let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;
        let open = guard
            .sessions
            .values()
            .filter(|s| s.user_id == user_id && !s.revoked && s.expires_unix > now);
        let mut open: Vec<_> = open.cloned().collect();
        open.sort_by(|a, b| (b.created_unix, &b.token_hash).cmp(&(a.created_unix, &a.token_hash)));
        Ok(open)
    }

    /// Ends all sessions of a user, except the one with the hash `keep`.
    pub fn revoke_user_sessions(&self, user_id: &str, keep: Option<&str>) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        guard.end_sessions(user_id, keep);
        Ok(())
    }

    /// Changes a role. Fails with [`AuthError::LastAdmin`] when nobody else with a password
    /// could manage the Hub afterwards.
    pub fn set_user_role(&self, user_id: &str, role: Role) -> Result<UserRecord, AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let user = guard
            .users
            .get(user_id)
            .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))?;
        let keeps_hub = user.record.role == Role::Admin && user.password_hash.is_some();
        if keeps_hub && role != Role::Admin && !guard.other_admin_can_sign_in(user_id) {
            return Err(AuthError::LastAdmin);
        }
        let user = guard
            .users
            .get_mut(user_id)
            .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))?;
        user.record.role = role;
        user.record.updated_unix = unix_now();
        Ok(user.record.clone())
    }

    pub fn two_factor(&self, user_id: &str) -> Option<PgTwoFactorRow> {
        let guard = self.inner.read().ok()?;
        guard.two_factor.get(user_id).cloned()
    }

    /// Whether this account needs a code after its password.
    ///
    /// A lock that cannot be read counts as on, so an error never skips the second step.
    pub fn uses_two_factor(&self, user_id: &str) -> bool {
        self.inner
            .read()
            .map_or(true, |guard| guard.two_factor.contains_key(user_id))
    }

    pub fn put_two_factor(&self, row: PgTwoFactorRow) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        guard.two_factor.insert(row.user_id.clone(), row);
        Ok(())
    }

    pub fn remove_two_factor(&self, user_id: &str) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        guard.two_factor.remove(user_id);
        Ok(())
    }

    /// Whether this account belongs to a person at a sign-in provider.
    pub fn uses_sso(&self, user_id: &str) -> bool {
        self.inner
            .read()
            .is_ok_and(|guard| guard.identities.values().any(|id| id == user_id))
    }

    /// Finds the account of a person at a provider. Only issuer and subject count.
    pub fn sso_user(&self, issuer: &str, subject: &str) -> Option<UserRecord> {
        let guard = self.inner.read().ok()?;
        let id = guard
            .identities
            .get(&(issuer.to_owned(), subject.to_owned()))?;
        guard.users.get(id).map(|user| user.record.clone())
    }

    pub fn link_sso(&self, issuer: &str, subject: &str, user_id: &str) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let who = (issuer.to_owned(), subject.to_owned());
        guard.identities.insert(who, user_id.to_owned());
        Ok(())
    }

    /// Adds an account without a password, for a person at a provider. When `wanted` is
    /// taken, the name gets a number.
    pub fn create_sso_user(
        &self,
        wanted: &str,
        display_name: &str,
        role: Role,
    ) -> Result<UserRecord, AuthError> {
        let wanted = normalize_username(wanted)?;
        let id = generate_prefixed_id("usr")?;
        let now = unix_now();
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let mut username = wanted.clone();
        let mut number = 2_u32;
        while guard.usernames.contains_key(&username) {
            username = format!("{wanted}-{number}");
            number += 1;
        }
        let display_name = match display_name.trim() {
            "" => username.clone(),
            name => name.chars().take(128).collect(),
        };
        guard.insert_new_user(StoredUser {
            record: UserRecord {
                id,
                username,
                display_name,
                role,
                disabled: false,
                created_unix: now,
                updated_unix: now,
            },
            password_hash: None,
        })
    }
}
