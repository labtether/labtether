//! Slows down guessing: wrong passwords per account and per client address, wrong tokens
//! per client address.
//!
//! Nobody is locked out for good. A wait has an upper limit and tries during a wait do not
//! make it longer. An address from which a person signed in before is not held up by wrong
//! passwords that others send for the same account.

mod codes;
mod trusted_proxies;

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap};

use crate::audit_log::AuditLog;
use crate::http_util::ApiError;

pub use codes::CodeTry;
pub use trusted_proxies::TrustedProxies;

/// Wrong tries are forgotten after this time without another one.
const FORGET_AFTER: Duration = Duration::from_secs(60 * 60);
const FIRST_WAIT: Duration = Duration::from_secs(5);
/// Most accounts or addresses remembered at once.
const MAX_REMEMBERED: usize = 4096;
/// Addresses remembered per account after a sign-in.
const MAX_KNOWN_ADDRESSES: usize = 16;
/// Wrong tokens remembered per address, to tell guessing from one device that tries again.
const MAX_SEEN_TOKENS: usize = 32;

struct Rule {
    /// The wrong try that starts the first wait.
    allowed: u32,
    longest_wait: Duration,
}

/// The person who owns the account must get in again soon after an attack ends.
const ACCOUNT: Rule = Rule {
    allowed: 5,
    longest_wait: Duration::from_secs(60),
};
const ADDRESS: Rule = Rule {
    allowed: 10,
    longest_wait: Duration::from_secs(5 * 60),
};

impl Rule {
    fn wait_after(&self, wrong: u32) -> Option<Duration> {
        let doublings = wrong.checked_sub(self.allowed)?.min(16);
        Some((FIRST_WAIT * 2_u32.pow(doublings)).min(self.longest_wait))
    }
}

/// The address a request came from. All addresses of one IPv6 network count as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Client(Option<IpAddr>);

impl Client {
    /// Reads the address the server put on the request without trusting forwarding headers.
    pub fn of(extensions: &Extensions) -> Self {
        let peer = extensions.get::<ConnectInfo<SocketAddr>>();
        Self::from_ip(peer.map(|ConnectInfo(address)| address.ip()))
    }

    /// Reads the client address from the request, resolving `X-Forwarded-For` / `X-Real-IP`
    /// only when the TCP peer matches the configured [`TrustedProxies`] extension.
    pub fn of_request(extensions: &Extensions, headers: &HeaderMap) -> Self {
        let peer = extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(address)| address.ip());
        let resolved = match extensions.get::<TrustedProxies>() {
            Some(proxies) => proxies.resolve_client(peer, headers),
            None => peer,
        };
        Self::from_ip(resolved)
    }

    fn from_ip(ip: Option<IpAddr>) -> Self {
        Self(ip.map(|ip| match ip.to_canonical() {
            IpAddr::V6(v6) => {
                let network = u128::from(v6) & (u128::MAX << 64);
                IpAddr::V6(Ipv6Addr::from(network))
            }
            v4 => v4,
        }))
    }
}

impl fmt::Display for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(IpAddr::V6(network)) => write!(f, "{network}/64"),
            Some(v4) => write!(f, "{v4}"),
            None => f.write_str("an unknown address"),
        }
    }
}

impl<S: Sync> FromRequestParts<S> for Client {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        Ok(Self::of_request(&parts.extensions, &parts.headers))
    }
}

struct Tries {
    wrong: u32,
    last: Instant,
    /// Hashes of the wrong tokens, with a key that exists only in this process.
    tokens: VecDeque<u64>,
}

impl Tries {
    fn new(now: Instant) -> Self {
        Self {
            wrong: 0,
            last: now,
            tokens: VecDeque::new(),
        }
    }

    fn wait(&self, rule: &Rule, now: Instant) -> Option<Duration> {
        let until = self.last + rule.wait_after(self.wrong)?;
        until
            .checked_duration_since(now)
            .filter(|left| !left.is_zero())
    }
}

#[derive(Default)]
struct State {
    /// Accounts by the hash of the name that was typed, whether the account exists or not.
    accounts: HashMap<u64, Tries>,
    addresses: HashMap<Client, Tries>,
    tokens: HashMap<Client, Tries>,
    /// Two-factor codes by the hash of the user id.
    codes: HashMap<u64, Tries>,
    known: HashMap<u64, VecDeque<Client>>,
}

/// Shared by every place that takes a password or a token.
#[derive(Clone, Default)]
pub struct SignInLimit {
    state: Arc<Mutex<State>>,
    hasher: RandomState,
    audit: AuditLog,
}

impl fmt::Debug for SignInLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignInLimit")
    }
}

/// One password try. It counts as wrong from the start, so many tries at the same time
/// cannot get past the limit. [`PasswordTry::right`] takes it back; dropping it does not.
#[must_use]
pub struct PasswordTry {
    limit: SignInLimit,
    account: u64,
    client: Client,
    /// The wait that starts now when the password is wrong.
    began_wait: Option<Duration>,
}

impl PasswordTry {
    /// Takes the try back and remembers the address for this account.
    pub fn right(self) {
        let mut state = self.limit.lock();
        state.accounts.remove(&self.account);
        if let Some(tries) = state.addresses.get_mut(&self.client) {
            // Others behind the same proxy or router may have used the tries up.
            tries.wrong = tries.wrong.saturating_sub(1).min(ADDRESS.allowed - 1);
            if tries.wrong == 0 {
                state.addresses.remove(&self.client);
            }
        }
        if self.client.0.is_none() {
            return;
        }
        if !state.known.contains_key(&self.account) && state.known.len() >= MAX_REMEMBERED {
            state.known.clear();
        }
        let known = state.known.entry(self.account).or_default();
        known.retain(|client| *client != self.client);
        if known.len() >= MAX_KNOWN_ADDRESSES {
            known.pop_front();
        }
        known.push_back(self.client);
    }
}

impl SignInLimit {
    /// Writes to `audit` when somebody has to wait.
    pub fn new(audit: AuditLog) -> Self {
        Self {
            audit,
            ..Self::default()
        }
    }

    /// Starts a password try, or refuses it while this client has to wait.
    pub fn password(&self, client: Client, account: &str) -> Result<PasswordTry, ApiError> {
        self.password_at(client, account, Instant::now())
            .map_err(|wait| wait_error("passwords", wait))
    }

    /// Ends a try with a wrong password and writes it to the audit log.
    pub async fn wrong_password(&self, tried: PasswordTry, account: &str) {
        let PasswordTry {
            client, began_wait, ..
        } = tried;
        let name: String = account.chars().take(64).collect();
        let from = format!("From {client}.");
        self.audit
            .record_for("unknown", "auth.login", &name, "denied", &from)
            .await;
        if let Some(wait) = began_wait {
            let detail = format!(
                "Too many wrong passwords, the last from {client}. Next try in {}.",
                in_words(wait)
            );
            self.audit
                .record_for("unknown", "auth.login.blocked", &name, "denied", &detail)
                .await;
        }
    }

    fn password_at(
        &self,
        client: Client,
        account: &str,
        now: Instant,
    ) -> Result<PasswordTry, Duration> {
        let account = self.hasher.hash_one(account);
        let mut state = self.lock();
        let known = state
            .known
            .get(&account)
            .is_some_and(|known| known.contains(&client));
        let by_address = wait(&state.addresses, &client, &ADDRESS, now);
        let by_account = wait(&state.accounts, &account, &ACCOUNT, now).filter(|_| !known);
        if let Some(wait) = by_address.max(by_account) {
            return Err(wait);
        }
        let by_address = count(&mut state.addresses, client, &ADDRESS, now);
        let by_account = if known {
            None
        } else {
            count(&mut state.accounts, account, &ACCOUNT, now)
        };
        Ok(PasswordTry {
            limit: self.clone(),
            account,
            client,
            began_wait: by_address.max(by_account),
        })
    }

    /// Refuses to look at a token while this client has to wait.
    pub fn token(&self, client: Client) -> Result<(), ApiError> {
        let left = wait(&self.lock().tokens, &client, &ADDRESS, Instant::now());
        left.map_or(Ok(()), |wait| Err(wait_error("tokens", wait)))
    }

    /// Counts a token the Hub does not know.
    pub async fn wrong_token(&self, client: Client, token: &str) {
        let Some(wait) = self.wrong_token_at(client, token, Instant::now()) else {
            return;
        };
        let detail = format!("Too many wrong tokens. Next try in {}.", in_words(wait));
        let target = client.to_string();
        self.audit
            .record_for("unknown", "auth.token.blocked", &target, "denied", &detail)
            .await;
    }

    /// Returns the wait that starts with this token. The same token again is a device with
    /// old settings, not a guess.
    fn wrong_token_at(&self, client: Client, token: &str, now: Instant) -> Option<Duration> {
        let token = self.hasher.hash_one(token);
        let mut state = self.lock();
        let seen = state.tokens.get(&client);
        if seen.is_some_and(|tries| tries.tokens.contains(&token)) {
            return None;
        }
        let began = count(&mut state.tokens, client, &ADDRESS, now);
        if let Some(tries) = state.tokens.get_mut(&client) {
            if tries.tokens.len() >= MAX_SEEN_TOKENS {
                tries.tokens.pop_front();
            }
            tries.tokens.push_back(token);
        }
        began
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn wait_error(what: &str, wait: Duration) -> ApiError {
    let seconds = whole_seconds(wait);
    ApiError::too_many_requests(format!(
        "Too many wrong {what}. Try again in {}.",
        in_words(wait)
    ))
    .with_retry_after(seconds)
    .with_no_store()
}

/// `40 seconds` or `3 minutes`, never shorter than the wait.
fn in_words(wait: Duration) -> String {
    match whole_seconds(wait) {
        1 => "1 second".to_owned(),
        seconds @ ..=119 => format!("{seconds} seconds"),
        seconds => format!("{} minutes", seconds.div_ceil(60)),
    }
}

fn whole_seconds(wait: Duration) -> u64 {
    wait.as_secs() + u64::from(wait.subsec_nanos() > 0)
}

fn wait<K: Eq + std::hash::Hash>(
    all: &HashMap<K, Tries>,
    key: &K,
    rule: &Rule,
    now: Instant,
) -> Option<Duration> {
    all.get(key)?.wait(rule, now)
}

/// Adds a wrong try and returns the wait that starts with it.
fn count<K: Eq + std::hash::Hash + Copy>(
    all: &mut HashMap<K, Tries>,
    key: K,
    rule: &Rule,
    now: Instant,
) -> Option<Duration> {
    if !all.contains_key(&key) {
        make_room(all, now);
    }
    let tries = all.entry(key).or_insert_with(|| Tries::new(now));
    if now.saturating_duration_since(tries.last) >= FORGET_AFTER {
        *tries = Tries::new(now);
    }
    tries.wrong = tries.wrong.saturating_add(1);
    tries.last = now;
    rule.wait_after(tries.wrong)
}

/// Drops the entry with the fewest wrong tries, so a flood of made-up names cannot clear
/// the count of an account under attack.
fn make_room<K: Eq + std::hash::Hash + Copy>(all: &mut HashMap<K, Tries>, now: Instant) {
    if all.len() < MAX_REMEMBERED {
        return;
    }
    all.retain(|_, tries| now.saturating_duration_since(tries.last) < FORGET_AFTER);
    if all.len() < MAX_REMEMBERED {
        return;
    }
    let least = all
        .iter()
        .min_by_key(|(_, tries)| (tries.wrong, tries.last));
    if let Some(key) = least.map(|(key, _)| *key) {
        all.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv6Addr};
    use std::time::{Duration, Instant};

    use super::{ACCOUNT, ADDRESS, Client, MAX_REMEMBERED, SignInLimit, in_words};

    fn client(last: u8) -> Client {
        Client::from_ip(Some(IpAddr::from([192, 0, 2, last])))
    }

    /// Tries wrong passwords from ever new addresses until the account has to wait.
    fn attack(limit: &SignInLimit, account: &str, now: Instant) {
        for last in 1..=u8::try_from(ACCOUNT.allowed).unwrap() {
            assert!(limit.password_at(client(last), account, now).is_ok());
        }
        assert!(limit.password_at(client(99), account, now).is_err());
    }

    /// Risk: passwords can be guessed without end, or somebody who sends wrong passwords
    /// keeps the owner out of the account.
    #[test]
    fn wrong_passwords_wait_longer_each_time_but_never_for_good() {
        let limit = SignInLimit::default();
        let home = client(200);
        let start = Instant::now();
        limit.password_at(home, "demo", start).unwrap().right();
        attack(&limit, "demo", start);

        // The owner's own address still works, and that clears the account.
        limit.password_at(home, "demo", start).unwrap().right();
        attack(&limit, "demo", start);

        let mut now = start;
        let mut waits = Vec::new();
        for _ in 0..8 {
            let wait = limit.password_at(client(98), "demo", now).err().unwrap();
            // Tries during the wait do not make it longer.
            let half = now + wait / 2;
            assert_eq!(
                limit.password_at(client(98), "demo", half).err(),
                Some(wait - wait / 2)
            );
            waits.push(wait.as_secs());
            now += wait;
            // Always another address, so only the account counts.
            let next = client(100 + u8::try_from(waits.len()).unwrap());
            assert!(limit.password_at(next, "demo", now).is_ok());
        }
        assert_eq!(waits, [5, 10, 20, 40, 60, 60, 60, 60]);

        // A new address gets in with the right password as soon as the wait is over.
        now += ACCOUNT.longest_wait;
        limit.password_at(client(97), "demo", now).unwrap().right();
    }

    /// Risk: one computer tries a password on many accounts, or changes its IPv6 address
    /// for every try.
    #[test]
    fn one_address_or_network_is_limited_across_accounts() {
        let limit = SignInLimit::default();
        let now = Instant::now();
        for turn in 1..=u128::from(ADDRESS.allowed) {
            let host = (0x2001_0db8_u128 << 96) | turn;
            let from = Client::from_ip(Some(IpAddr::V6(Ipv6Addr::from(host))));
            let name = format!("name{turn}");
            assert!(limit.password_at(from, &name, now).is_ok());
        }
        let last = Client::from_ip(Some("2001:db8::ffff".parse().unwrap()));
        assert!(limit.password_at(last, "another", now).is_err());
        let other_network = Client::from_ip(Some("2001:db8:0:1::1".parse().unwrap()));
        assert!(limit.password_at(other_network, "another", now).is_ok());
    }

    /// Risk: made-up names fill the memory, or push the attacked account out of it.
    #[test]
    fn memory_is_bounded_and_keeps_the_attacked_account() {
        let limit = SignInLimit::default();
        let now = Instant::now();
        attack(&limit, "demo", now);
        for turn in 0..u32::try_from(MAX_REMEMBERED).unwrap() + 500 {
            let [.., high, low] = turn.to_be_bytes();
            let from = Client::from_ip(Some(IpAddr::from([10, 1, high, low])));
            let _ = limit.password_at(from, &format!("made-up-{turn}"), now);
        }
        let state = limit.lock();
        assert_eq!(state.accounts.len(), MAX_REMEMBERED);
        assert_eq!(state.addresses.len(), MAX_REMEMBERED);
        drop(state);
        assert!(limit.password_at(client(99), "demo", now).is_err());
    }

    /// Risk: one device with an old token that keeps trying stops every other device
    /// behind the same address, or tokens can be guessed without end.
    #[test]
    fn only_different_wrong_tokens_count() {
        let limit = SignInLimit::default();
        let now = Instant::now();
        for _ in 0..100 {
            assert_eq!(limit.wrong_token_at(client(1), "old-token", now), None);
        }
        assert!(limit.token(client(1)).is_ok());
        for turn in 2..ADDRESS.allowed {
            assert_eq!(
                limit.wrong_token_at(client(1), &format!("guess{turn}"), now),
                None
            );
        }
        assert!(limit.wrong_token_at(client(1), "last guess", now).is_some());
        assert!(limit.token(client(1)).is_err());
        assert!(limit.token(client(2)).is_ok());
        // Passwords have their own count.
        assert!(limit.password_at(client(1), "demo", now).is_ok());
    }

    #[test]
    fn waits_are_written_in_words() {
        let words = |seconds| in_words(Duration::from_secs(seconds));
        assert_eq!(
            [words(1), words(40), words(300)],
            ["1 second", "40 seconds", "5 minutes"]
        );
        assert_eq!(in_words(Duration::from_millis(4_200)), "5 seconds");
    }
}
