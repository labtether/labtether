//! Thread-safe in-memory `AuthService` mirroring the `users`, `sessions`, and `api_keys` schema.

use std::collections::BTreeMap;
use std::sync::RwLock;

use aws_lc_rs::{constant_time, rand};
use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD, HEXLOWER};
use labtether_hub_db::unix_now;
use sha2::{Digest, Sha256};

use super::password::{PasswordHash, verify_dummy_password};
use super::{
    API_KEY_PREFIX_TAG, ApiKeyRecord, AuthError, AuthMethod, Principal, Role, SessionRecord,
    UserRecord, validate_scopes,
};

const MAX_USERNAME_LEN: usize = 128;
const MAX_KEY_NAME_LEN: usize = 128;
const SESSION_TOKEN_BYTES: usize = 32;
const API_KEY_PREFIX_BYTES: usize = 3;
const API_KEY_PREFIX_CHARS: usize = 4;
const API_KEY_SECRET_BYTES: usize = 32;
const ID_RANDOM_BYTES: usize = 16;

#[derive(Debug, Clone)]
struct StoredUser {
    record: UserRecord,
    password_hash: PasswordHash,
}

#[derive(Debug, Default)]
struct AuthState {
    users: BTreeMap<String, StoredUser>,
    usernames: BTreeMap<String, String>,
    sessions: BTreeMap<String, SessionRecord>,
    api_keys: BTreeMap<String, ApiKeyRecord>,
}

/// Thread-safe authentication store for users, sessions, and scoped API keys.
#[derive(Debug, Default)]
pub struct AuthService {
    inner: RwLock<AuthState>,
}

impl AuthService {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new local user with a PBKDF2-HMAC-SHA256 password hash.
    pub fn create_user(
        &self,
        username: &str,
        display_name: &str,
        role: Role,
        password: &str,
    ) -> Result<UserRecord, AuthError> {
        let username = normalize_username(username)?;
        let display_name = {
            let trimmed = display_name.trim();
            if trimmed.is_empty() {
                username.clone()
            } else {
                trimmed.to_owned()
            }
        };
        // Compute PBKDF2 outside the lock so concurrent reads are not stalled.
        let password_hash = PasswordHash::hash_password(password)?;
        let id = generate_prefixed_id("usr")?;
        let now = unix_now();
        let record = UserRecord {
            id: id.clone(),
            username: username.clone(),
            display_name,
            role,
            disabled: false,
            created_unix: now,
            updated_unix: now,
        };

        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        if guard.usernames.contains_key(&username) {
            return Err(AuthError::UsernameExists(username));
        }
        guard.usernames.insert(username, id.clone());
        guard.users.insert(
            id,
            StoredUser {
                record: record.clone(),
                password_hash,
            },
        );
        Ok(record)
    }

    /// Authenticates a user by password and issues a new session token.
    ///
    /// Returns `(plaintext_token, session_record)`. Only the SHA-256 hash is stored.
    pub fn authenticate_password(
        &self,
        username: &str,
        password: &str,
        ttl_secs: i64,
    ) -> Result<(String, SessionRecord), AuthError> {
        if ttl_secs <= 0 {
            return Err(AuthError::InvalidDuration);
        }
        let normalized = username.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            let _ = verify_dummy_password(password);
            return Err(AuthError::InvalidCredentials);
        }

        let snapshot = {
            let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;
            guard
                .usernames
                .get(&normalized)
                .and_then(|id| guard.users.get(id))
                .map(|user| (user.record.id.clone(), user.password_hash.clone()))
        };

        let Some((user_id, password_hash)) = snapshot else {
            let _ = verify_dummy_password(password);
            return Err(AuthError::InvalidCredentials);
        };

        if !password_hash.verify_password(password) {
            return Err(AuthError::InvalidCredentials);
        }

        let mut token_bytes = [0_u8; SESSION_TOKEN_BYTES];
        rand::fill(&mut token_bytes).map_err(|_| AuthError::CryptoFailed)?;
        let plaintext_token = BASE64URL_NOPAD.encode(&token_bytes);
        let token_hash = hash_secret_hex(&plaintext_token);

        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let user = guard
            .users
            .get(&user_id)
            .ok_or(AuthError::InvalidCredentials)?;
        if user.record.disabled {
            return Err(AuthError::UserDisabled);
        }

        let now = unix_now();
        let expires_unix = now
            .checked_add(ttl_secs)
            .ok_or(AuthError::InvalidDuration)?;
        let session = SessionRecord {
            token_hash: token_hash.clone(),
            user_id,
            created_unix: now,
            expires_unix,
            revoked: false,
        };
        guard.sessions.insert(token_hash, session.clone());
        Ok((plaintext_token, session))
    }

    /// Validates a plaintext session token against the current wall-clock time.
    pub fn validate_session(&self, plaintext_token: &str) -> Result<Principal, AuthError> {
        self.validate_session_at(plaintext_token, unix_now())
    }

    /// Validates a plaintext session token at an explicit Unix timestamp (in seconds).
    pub fn validate_session_at(
        &self,
        plaintext_token: &str,
        now_unix: i64,
    ) -> Result<Principal, AuthError> {
        if plaintext_token.is_empty() {
            return Err(AuthError::SessionNotFound);
        }
        let candidate_hash = hash_secret_hex(plaintext_token);
        let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;

        let mut matched_key: Option<String> = None;
        for (stored_hash, session) in &guard.sessions {
            if constant_time::verify_slices_are_equal(
                session.token_hash.as_bytes(),
                candidate_hash.as_bytes(),
            )
            .is_ok()
            {
                matched_key = Some(stored_hash.clone());
            }
        }
        let key = matched_key.ok_or(AuthError::SessionNotFound)?;
        let session = guard.sessions.get(&key).ok_or(AuthError::SessionNotFound)?;
        let user = guard
            .users
            .get(&session.user_id)
            .ok_or_else(|| AuthError::UserNotFound(session.user_id.clone()))?;
        if user.record.disabled {
            return Err(AuthError::UserDisabled);
        }
        if session.revoked {
            return Err(AuthError::SessionRevoked);
        }
        if now_unix >= session.expires_unix {
            return Err(AuthError::SessionExpired);
        }

        Ok(Principal {
            user_id: user.record.id.clone(),
            username: user.record.username.clone(),
            role: user.record.role,
            scopes: vec!["*".to_owned()],
            auth_method: AuthMethod::Session,
        })
    }

    /// Revokes an active session using its plaintext bearer token.
    pub fn revoke_session(&self, plaintext_token: &str) -> Result<(), AuthError> {
        if plaintext_token.is_empty() {
            return Err(AuthError::SessionNotFound);
        }
        let token_hash = hash_secret_hex(plaintext_token);
        self.revoke_session_by_hash(&token_hash)
    }

    /// Revokes an active session using its stored SHA-256 `token_hash`.
    pub fn revoke_session_by_hash(&self, token_hash: &str) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let session = guard
            .sessions
            .get_mut(token_hash)
            .ok_or(AuthError::SessionNotFound)?;
        session.revoked = true;
        Ok(())
    }

    /// Removes expired or revoked sessions at or before `now_unix` and returns the count removed.
    pub fn prune_expired_sessions(&self, now_unix: i64) -> Result<usize, AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let before = guard.sessions.len();
        guard
            .sessions
            .retain(|_, s| !s.revoked && s.expires_unix > now_unix);
        Ok(before.saturating_sub(guard.sessions.len()))
    }

    /// Hydrates a persisted user record with an already-encoded password hash.
    pub fn import_user_with_hash(
        &self,
        record: UserRecord,
        encoded_password_hash: &str,
    ) -> Result<(), AuthError> {
        let password_hash = PasswordHash::parse(encoded_password_hash)?;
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

    /// Creates a scoped API key owned by `user_id`.
    ///
    /// Returns `(plaintext_key, api_key_record)`. Only the prefix and SHA-256 hash are stored.
    pub fn create_api_key(
        &self,
        user_id: &str,
        name: &str,
        scopes: Vec<String>,
        expires_unix: Option<i64>,
    ) -> Result<(String, ApiKeyRecord), AuthError> {
        let name = name.trim();
        if name.is_empty() || name.len() > MAX_KEY_NAME_LEN {
            return Err(AuthError::InvalidKeyName);
        }
        let scopes = validate_scopes(&scopes)?;
        let now = unix_now();
        if let Some(exp) = expires_unix
            && exp <= now
        {
            return Err(AuthError::InvalidExpiry);
        }

        let (key_prefix, plaintext_key) = generate_api_key()?;
        let key_hash = hash_secret_hex(&plaintext_key);
        let id = generate_prefixed_id("key")?;

        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let user = guard
            .users
            .get(user_id)
            .ok_or_else(|| AuthError::UserNotFound(user_id.to_owned()))?;
        if user.record.disabled {
            return Err(AuthError::UserDisabled);
        }

        let record = ApiKeyRecord {
            id: id.clone(),
            user_id: user_id.to_owned(),
            name: name.to_owned(),
            key_prefix,
            key_hash,
            scopes,
            created_unix: now,
            last_used_unix: None,
            expires_unix,
            revoked: false,
        };
        guard.api_keys.insert(id, record.clone());
        Ok((plaintext_key, record))
    }

    /// Validates a plaintext API key against the current wall-clock time.
    pub fn validate_api_key(&self, plaintext_key: &str) -> Result<Principal, AuthError> {
        self.validate_api_key_at(plaintext_key, unix_now())
    }

    /// Validates a plaintext API key at an explicit Unix timestamp and updates `last_used_unix`.
    pub fn validate_api_key_at(
        &self,
        plaintext_key: &str,
        now_unix: i64,
    ) -> Result<Principal, AuthError> {
        if !is_api_key_format(plaintext_key) {
            return Err(AuthError::InvalidApiKey);
        }
        let candidate_hash = hash_secret_hex(plaintext_key);
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;

        let mut matched_id: Option<String> = None;
        for (id, record) in &guard.api_keys {
            if constant_time::verify_slices_are_equal(
                record.key_hash.as_bytes(),
                candidate_hash.as_bytes(),
            )
            .is_ok()
            {
                matched_id = Some(id.clone());
            }
        }
        let key_id = matched_id.ok_or(AuthError::InvalidApiKey)?;
        let (owner_id, revoked, expires_unix, scopes) = {
            let record = guard
                .api_keys
                .get(&key_id)
                .ok_or(AuthError::InvalidApiKey)?;
            (
                record.user_id.clone(),
                record.revoked,
                record.expires_unix,
                record.scopes.clone(),
            )
        };
        let principal = {
            let user = guard
                .users
                .get(&owner_id)
                .ok_or_else(|| AuthError::UserNotFound(owner_id.clone()))?;
            if user.record.disabled {
                return Err(AuthError::UserDisabled);
            }
            if revoked {
                return Err(AuthError::ApiKeyRevoked);
            }
            if let Some(exp) = expires_unix
                && now_unix >= exp
            {
                return Err(AuthError::ApiKeyExpired);
            }
            Principal {
                user_id: user.record.id.clone(),
                username: user.record.username.clone(),
                role: user.record.role,
                scopes,
                auth_method: AuthMethod::ApiKey,
            }
        };
        if let Some(record) = guard.api_keys.get_mut(&key_id) {
            record.last_used_unix = Some(now_unix);
        }
        Ok(principal)
    }

    /// Revokes an API key by its record identifier.
    pub fn revoke_api_key(&self, key_id: &str) -> Result<(), AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
        let record = guard
            .api_keys
            .get_mut(key_id)
            .ok_or_else(|| AuthError::ApiKeyNotFound(key_id.to_owned()))?;
        record.revoked = true;
        Ok(())
    }

    /// Lists all users ordered deterministically by username.
    pub fn list_users(&self) -> Result<Vec<UserRecord>, AuthError> {
        let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;
        let mut users: Vec<UserRecord> = guard.users.values().map(|u| u.record.clone()).collect();
        users.sort_by(|a, b| a.username.cmp(&b.username));
        Ok(users)
    }

    /// Enables or disables a user account. Disabling also revokes all existing sessions for that user.
    pub fn set_user_disabled(
        &self,
        user_id: &str,
        disabled: bool,
    ) -> Result<UserRecord, AuthError> {
        let mut guard = self.inner.write().map_err(|_| AuthError::LockPoisoned)?;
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

    /// Lists API keys, optionally filtered to a single owning `user_id`.
    pub fn list_api_keys(&self, user_id: Option<&str>) -> Result<Vec<ApiKeyRecord>, AuthError> {
        let guard = self.inner.read().map_err(|_| AuthError::LockPoisoned)?;
        let keys = guard
            .api_keys
            .values()
            .filter(|k| user_id.is_none_or(|owner| k.user_id == owner))
            .cloned()
            .collect();
        Ok(keys)
    }
}

/// Extracts `<prefix>` from a LabTether API key formatted as `lt_<prefix>_<secret>`.
pub fn extract_api_key_prefix(raw: &str) -> Option<&str> {
    let rest = raw.strip_prefix(API_KEY_PREFIX_TAG)?;
    let (prefix, secret) = rest.split_once('_')?;
    if prefix.is_empty() || secret.is_empty() {
        return None;
    }
    if prefix.chars().any(|c| !c.is_ascii_alphanumeric())
        || secret.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(prefix)
}

/// Returns whether `raw` matches the `lt_<prefix>_<secret>` API key format.
pub fn is_api_key_format(raw: &str) -> bool {
    extract_api_key_prefix(raw).is_some()
}

fn normalize_username(raw: &str) -> Result<String, AuthError> {
    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.is_empty()
        || normalized.len() > MAX_USERNAME_LEN
        || normalized
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(AuthError::InvalidUsername);
    }
    Ok(normalized)
}

fn generate_prefixed_id(prefix: &str) -> Result<String, AuthError> {
    let mut bytes = [0_u8; ID_RANDOM_BYTES];
    rand::fill(&mut bytes).map_err(|_| AuthError::CryptoFailed)?;
    Ok(format!("{prefix}_{}", HEXLOWER.encode(&bytes)))
}

fn generate_api_key() -> Result<(String, String), AuthError> {
    let mut prefix_bytes = [0_u8; API_KEY_PREFIX_BYTES];
    rand::fill(&mut prefix_bytes).map_err(|_| AuthError::CryptoFailed)?;
    let prefix = BASE32_NOPAD
        .encode(&prefix_bytes)
        .to_ascii_lowercase()
        .chars()
        .take(API_KEY_PREFIX_CHARS)
        .collect::<String>();

    let mut secret_bytes = [0_u8; API_KEY_SECRET_BYTES];
    rand::fill(&mut secret_bytes).map_err(|_| AuthError::CryptoFailed)?;
    let secret = BASE32_NOPAD.encode(&secret_bytes).to_ascii_lowercase();

    let plaintext = format!("{API_KEY_PREFIX_TAG}{prefix}_{secret}");
    Ok((prefix, plaintext))
}

fn hash_secret_hex(secret: &str) -> String {
    let digest = Sha256::digest(secret.as_bytes());
    let mut raw = [0_u8; 32];
    raw.copy_from_slice(&digest);
    HEXLOWER.encode(&raw)
}
