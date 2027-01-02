//! Two-factor sign-in: the keys being set up, the sign-ins that wait for a code, and which
//! codes are right.

mod routes;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use labtether_client_core::two_factor::CodeNeeded;
use labtether_hub_core::auth::AuthError;
use labtether_hub_core::auth::totp;
use labtether_hub_db::pg_sign_in::{Json, PgTwoFactorRow, TWO_FACTOR_SCOPE};
use labtether_hub_db::unix_now;
use tokio::sync::Mutex as AsyncMutex;

use super::sha256_hex;
use crate::accounts::Accounts;
use crate::data_key::KeySlot;
use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;

pub(super) use routes::{
    check_password, end_sign_in, new_recovery_codes, reset_for_user, set_up, state_of_mine,
    turn_off, turn_on,
};

/// Time to type the code after the password was right.
const CHALLENGE_TTL: Duration = Duration::from_secs(5 * 60);
/// Time to add the key to an app.
const SETUP_TTL: Duration = Duration::from_secs(10 * 60);
/// Wrong codes after which the password is asked for again.
const TRIES_PER_CHALLENGE: u8 = 5;
const CHALLENGES_PER_USER: usize = 8;

struct Challenge {
    user_id: String,
    until: Instant,
    wrong: u8,
}

struct Setup {
    key: String,
    until: Instant,
}

/// Which code let somebody in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CodeUsed {
    App,
    Recovery { left: usize },
}

/// Why a code did not.
#[derive(Debug)]
pub(super) enum CodeRefused {
    Wrong,
    /// Right, but somebody already used it.
    Used,
    /// The Hub cannot check it now, which is not the person's fault.
    Hub(ApiError),
}

/// Shared by all routes that take a code.
#[derive(Clone, Default)]
pub(super) struct TwoFactor {
    pub(super) key: KeySlot,
    /// By the hash of the challenge token. Only who knew the password has one.
    challenges: Arc<Mutex<HashMap<String, Challenge>>>,
    /// By user id.
    setups: Arc<Mutex<HashMap<String, Setup>>>,
    /// Codes are checked one at a time, so one code cannot be used twice at the same moment.
    checking: Arc<AsyncMutex<()>>,
}

fn locked<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TwoFactor {
    /// Lets somebody who knew the password of `user_id` go on with a code.
    pub(super) fn challenge(&self, user_id: &str) -> Result<CodeNeeded, ApiError> {
        let token = random_token()?;
        let now = Instant::now();
        let mut open = locked(&self.challenges);
        open.retain(|_, challenge| challenge.until > now);
        let mine = open.iter().filter(|(_, c)| c.user_id == user_id);
        if mine.clone().count() >= CHALLENGES_PER_USER {
            let oldest = mine
                .min_by_key(|(_, c)| c.until)
                .map(|(key, _)| key.clone());
            oldest.and_then(|key| open.remove(&key));
        }
        let challenge = Challenge {
            user_id: user_id.to_owned(),
            until: now + CHALLENGE_TTL,
            wrong: 0,
        };
        open.insert(sha256_hex(&token), challenge);
        Ok(CodeNeeded {
            requires_2fa: true,
            challenge_token: token,
            expires_unix: unix_now().saturating_add(CHALLENGE_TTL.as_secs().cast_signed()),
        })
    }

    /// Returns whose sign-in waits for a code.
    fn challenged(&self, token: &str) -> Option<String> {
        let open = locked(&self.challenges);
        let challenge = open.get(&sha256_hex(token))?;
        (challenge.until > Instant::now()).then(|| challenge.user_id.clone())
    }

    fn end_challenge(&self, token: &str) {
        locked(&self.challenges).remove(&sha256_hex(token));
    }

    fn count_wrong_code(&self, token: &str) {
        let mut open = locked(&self.challenges);
        let key = sha256_hex(token);
        let Some(challenge) = open.get_mut(&key) else {
            return;
        };
        challenge.wrong += 1;
        if challenge.wrong >= TRIES_PER_CHALLENGE {
            open.remove(&key);
        }
    }

    /// Forgets what a user has begun, because their password or two-factor sign-in changed.
    pub(super) fn forget(&self, user_id: &str) {
        locked(&self.challenges).retain(|_, c| c.user_id != user_id);
        locked(&self.setups).remove(user_id);
    }

    fn begin_setup(&self, user_id: &str, key: &str) {
        let now = Instant::now();
        let mut setups = locked(&self.setups);
        setups.retain(|_, setup| setup.until > now);
        let setup = Setup {
            key: key.to_owned(),
            until: now + SETUP_TTL,
        };
        setups.insert(user_id.to_owned(), setup);
    }

    fn setup_key(&self, user_id: &str) -> Option<String> {
        let setups = locked(&self.setups);
        let setup = setups.get(user_id)?;
        (setup.until > Instant::now()).then(|| setup.key.clone())
    }

    /// Checks a code from the app or a recovery code, and saves that it was used before it
    /// lets anybody in.
    async fn accept(
        &self,
        accounts: &Accounts,
        pg: Option<&PgHubRepos>,
        user_id: &str,
        typed: &str,
    ) -> Result<CodeUsed, CodeRefused> {
        let _one_at_a_time = self.checking.lock().await;
        // Reset or turned off in the meantime.
        let row = accounts.service().two_factor(user_id);
        let mut row = row.ok_or_else(|| CodeRefused::Hub(start_again()))?;
        let code = totp::tidy(typed);
        let used = if totp::is_app_code(&code) {
            let key = row.sealed_key.as_ref().and_then(|sealed| {
                let data_key = self.key.get();
                data_key.open(TWO_FACTOR_SCOPE, user_id, sealed)
            });
            let key = key.ok_or_else(|| CodeRefused::Hub(unreadable_key()))?;
            let step = totp::matching_step(&key, &code, unix_now()).ok_or(CodeRefused::Wrong)?;
            if step <= row.last_step {
                return Err(CodeRefused::Used);
            }
            row.last_step = step;
            CodeUsed::App
        } else {
            let codes = &mut row.recovery_codes.0;
            let found = totp::matching_recovery_code(user_id, &code, codes);
            codes[found.ok_or(CodeRefused::Wrong)?].used_unix = Some(unix_now());
            CodeUsed::Recovery { left: unused(&row) }
        };
        if let Some(pg) = pg {
            let saved = pg.auth.save_two_factor_use(&row).await;
            saved.map_err(|err| CodeRefused::Hub(not_saved(&err)))?;
        }
        let kept = accounts.service().put_two_factor(row);
        kept.map_err(|err| CodeRefused::Hub(not_saved(&err)))?;
        Ok(used)
    }

    /// Turns two-factor sign-in on with the key that `code` proves to be in an app. Returns
    /// the recovery codes.
    async fn turn_on(
        &self,
        accounts: &Accounts,
        pg: Option<&PgHubRepos>,
        user_id: &str,
        typed: &str,
    ) -> Result<Vec<String>, CodeRefused> {
        let _one_at_a_time = self.checking.lock().await;
        if accounts.service().uses_two_factor(user_id) {
            return Err(CodeRefused::Hub(already_on()));
        }
        let key = self.setup_key(user_id).ok_or_else(|| {
            let late = "This key has expired. Close this window and start again.";
            CodeRefused::Hub(ApiError::bad_request(late).with_code("start_again"))
        })?;
        let now = unix_now();
        let step = totp::matching_step(&key, &totp::tidy(typed), now);
        let last_step = step.ok_or(CodeRefused::Wrong)?;
        let sealed = self.key.get().seal(TWO_FACTOR_SCOPE, user_id, &key);
        let sealed = sealed.map_err(|why| CodeRefused::Hub(ApiError::conflict(why)))?;
        let codes = totp::new_recovery_codes(user_id);
        let (codes, hashes) = codes.map_err(|err| CodeRefused::Hub(not_saved(&err)))?;
        let row = PgTwoFactorRow {
            user_id: user_id.to_owned(),
            sealed_key: Some(sealed),
            enabled_unix: now,
            last_step,
            recovery_codes: Json(hashes),
        };
        if let Some(pg) = pg {
            let saved = pg.auth.insert_two_factor(&row).await;
            saved.map_err(|err| CodeRefused::Hub(not_saved(&err)))?;
        }
        let kept = accounts.service().put_two_factor(row);
        kept.map_err(|err| CodeRefused::Hub(not_saved(&err)))?;
        self.forget(user_id);
        Ok(codes)
    }

    /// Replaces the recovery codes and returns the new ones.
    async fn replace_recovery_codes(
        &self,
        accounts: &Accounts,
        pg: Option<&PgHubRepos>,
        user_id: &str,
    ) -> Result<Vec<String>, ApiError> {
        let _one_at_a_time = self.checking.lock().await;
        let row = accounts.service().two_factor(user_id);
        let mut row = row.ok_or_else(start_again)?;
        let codes = totp::new_recovery_codes(user_id);
        let (codes, hashes) = codes.map_err(|err| not_saved(&err))?;
        row.recovery_codes = Json(hashes);
        if let Some(pg) = pg {
            let saved = pg.auth.save_two_factor_use(&row).await;
            saved.map_err(|err| not_saved(&err))?;
        }
        let kept = accounts.service().put_two_factor(row);
        kept.map_err(|err| not_saved(&err))?;
        Ok(codes)
    }

    async fn remove(
        &self,
        accounts: &Accounts,
        pg: Option<&PgHubRepos>,
        user_id: &str,
    ) -> Result<(), ApiError> {
        let _one_at_a_time = self.checking.lock().await;
        if let Some(pg) = pg {
            let deleted = pg.auth.delete_two_factor(user_id).await;
            deleted.map_err(|err| not_saved(&err))?;
        }
        let removed = accounts.service().remove_two_factor(user_id);
        removed.map_err(|err| not_saved(&err))?;
        self.forget(user_id);
        Ok(())
    }
}

fn unused(row: &PgTwoFactorRow) -> usize {
    let codes = row.recovery_codes.0.iter();
    codes.filter(|code| code.used_unix.is_none()).count()
}

/// A token of 32 random bytes.
pub(super) fn random_token() -> Result<String, ApiError> {
    let mut bytes = [0_u8; 32];
    aws_lc_rs::rand::fill(&mut bytes)
        .map_err(|_| ApiError::internal("The Hub could not do this. Try again."))?;
    Ok(data_encoding::BASE64URL_NOPAD.encode(&bytes))
}

pub(super) fn not_saved(err: &dyn std::fmt::Display) -> ApiError {
    eprintln!("labtether-hub: sign-in change not saved: {err}");
    ApiError::unavailable("The Hub could not save this. Try again.")
}

fn already_on() -> ApiError {
    ApiError::conflict("Two-factor sign-in is already on.")
}

fn start_again() -> ApiError {
    ApiError::bad_request("This sign-in took too long. Enter your password again.")
        .with_code("start_again")
}

fn unreadable_key() -> ApiError {
    ApiError::conflict(
        "The Hub cannot read the key for your codes, because its encryption key is missing or has changed. Use a recovery code.",
    )
}

impl From<CodeRefused> for ApiError {
    fn from(refused: CodeRefused) -> Self {
        // Not a 401: apps take that for a session that has ended.
        match refused {
            CodeRefused::Wrong => Self::forbidden("This code is wrong.").with_code("wrong_code"),
            CodeRefused::Used => {
                Self::forbidden("This code was already used. Wait for the next one.")
                    .with_code("wrong_code")
            }
            CodeRefused::Hub(error) => error,
        }
    }
}

/// Refusals that a person can do nothing about but try again.
pub(super) fn unavailable(_: AuthError) -> ApiError {
    ApiError::internal("The Hub could not do this. Try again.")
}
