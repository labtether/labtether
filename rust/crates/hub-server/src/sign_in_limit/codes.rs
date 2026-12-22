//! Wrong codes from authenticator apps and wrong recovery codes, per account.
//!
//! Whoever types a code already knew the password, so an address from which the person
//! signed in before gets no exception here, and the waits get longer than for a password.

use std::hash::BuildHasher;
use std::time::{Duration, Instant};

use super::{ADDRESS, Client, Rule, SignInLimit, count, in_words, wait, wait_error};
use crate::http_util::ApiError;

const CODES: Rule = Rule {
    allowed: 5,
    longest_wait: Duration::from_secs(15 * 60),
};

/// One code. It counts as wrong until [`CodeTry::right`] takes it back.
#[must_use]
pub struct CodeTry {
    limit: SignInLimit,
    account: u64,
    client: Client,
    began_wait: Option<Duration>,
}

impl CodeTry {
    pub fn right(self) {
        let mut state = self.limit.lock();
        state.codes.remove(&self.account);
        if let Some(tries) = state.addresses.get_mut(&self.client) {
            tries.wrong = tries.wrong.saturating_sub(1);
        }
    }
}

impl SignInLimit {
    /// Starts a try with a code for `user_id`, or refuses it while there is a wait.
    pub fn code(&self, client: Client, user_id: &str) -> Result<CodeTry, ApiError> {
        self.code_at(client, user_id, Instant::now())
            .map_err(|wait| wait_error("codes", wait))
    }

    /// Ends a try with a wrong code and writes it to the audit log.
    pub async fn wrong_code(&self, tried: CodeTry, username: &str) {
        let CodeTry {
            client, began_wait, ..
        } = tried;
        let detail = format!("Wrong two-factor code from {client}.");
        self.audit
            .record_for(username, "auth.login", "", "denied", &detail)
            .await;
        if let Some(wait) = began_wait {
            let detail = format!(
                "Too many wrong two-factor codes, the last from {client}. Next try in {}.",
                in_words(wait)
            );
            self.audit
                .record_for(username, "auth.login.blocked", username, "denied", &detail)
                .await;
        }
    }

    fn code_at(&self, client: Client, user_id: &str, now: Instant) -> Result<CodeTry, Duration> {
        let account = self.hasher.hash_one(user_id);
        let mut state = self.lock();
        let by_address = wait(&state.addresses, &client, &ADDRESS, now);
        let by_account = wait(&state.codes, &account, &CODES, now);
        if let Some(wait) = by_address.max(by_account) {
            return Err(wait);
        }
        let by_address = count(&mut state.addresses, client, &ADDRESS, now);
        let by_account = count(&mut state.codes, account, &CODES, now);
        Ok(CodeTry {
            limit: self.clone(),
            account,
            client,
            began_wait: by_address.max(by_account),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: somebody who knows the password tries all codes, because each right password
    /// or a known address starts the count again.
    #[test]
    fn a_right_password_does_not_give_more_tries_for_the_code() {
        let limit = SignInLimit::default();
        let client = Client::from_ip(Some("192.0.2.7".parse().expect("address")));
        let now = Instant::now();
        for _ in 0..5 {
            let password = limit.password_at(client, "demo", now).ok().expect("try");
            password.right();
            assert!(limit.code_at(client, "usr_1", now).is_ok());
        }
        limit
            .password_at(client, "demo", now)
            .ok()
            .expect("try")
            .right();
        let wait = limit.code_at(client, "usr_1", now).err();
        assert_eq!(wait, Some(Duration::from_secs(5)));
        assert!(limit.code_at(client, "usr_2", now).is_ok());
        let later = now + Duration::from_secs(5);
        limit
            .code_at(client, "usr_1", later)
            .ok()
            .expect("try")
            .right();
        assert!(limit.code_at(client, "usr_1", later).is_ok());
    }
}
