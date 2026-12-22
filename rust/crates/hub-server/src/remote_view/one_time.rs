//! Secrets that work once and for a short time.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use aws_lc_rs::{digest, rand};
use data_encoding::BASE64URL_NOPAD;

const SECRET_BYTES: usize = 32;
/// Secrets that nobody has used yet.
const MAX_WAITING: usize = 1024;

type Hash = [u8; digest::SHA256_OUTPUT_LEN];

struct Entry<T> {
    value: T,
    ends: Instant,
}

/// Hands out random secrets and gives back, once, what each stands for. It keeps only the
/// SHA-256 of a secret.
pub(super) struct OneTime<T> {
    entries: Mutex<HashMap<Hash, Entry<T>>>,
}

impl<T> Default for OneTime<T> {
    fn default() -> Self {
        Self {
            entries: Mutex::default(),
        }
    }
}

impl<T> OneTime<T> {
    /// `None` when too many secrets are waiting.
    pub fn issue(&self, value: T, life: Duration) -> Option<String> {
        let mut bytes = [0_u8; SECRET_BYTES];
        rand::fill(&mut bytes).ok()?;
        let secret = BASE64URL_NOPAD.encode(&bytes);
        let now = Instant::now();
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|_, entry| now < entry.ends);
        if entries.len() >= MAX_WAITING {
            return None;
        }
        let ends = now + life;
        entries.insert(hash(&secret), Entry { value, ends });
        Some(secret)
    }

    /// `None` for a secret that is unknown, too old or used already.
    pub fn redeem(&self, secret: &str) -> Option<T> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = entries.remove(&hash(secret))?;
        (Instant::now() < entry.ends).then_some(entry.value)
    }
}

fn hash(secret: &str) -> Hash {
    let mut out = [0_u8; digest::SHA256_OUTPUT_LEN];
    out.copy_from_slice(digest::digest(&digest::SHA256, secret.as_bytes()).as_ref());
    out
}
