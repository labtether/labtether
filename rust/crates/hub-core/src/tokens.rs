//! Constant-time SHA-256 token registry with immediate revocation.

use std::collections::BTreeSet;
use std::sync::RwLock;

use sha2::{Digest, Sha256};

use crate::HubError;

#[derive(Debug, Default)]
struct TokenState {
    active_hashes: BTreeSet<[u8; 32]>,
    revoked_hashes: BTreeSet<[u8; 32]>,
}

/// Thread-safe SHA-256 token registry supporting constant-time checks and immediate revocation.
#[derive(Debug, Default)]
pub struct TokenRegistry {
    inner: RwLock<TokenState>,
}

impl TokenRegistry {
    pub fn allow(&self, token: &str) {
        let digest = hash_token(token);
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.revoked_hashes.remove(&digest);
        guard.active_hashes.insert(digest);
    }

    pub fn revoke(&self, token: &str) {
        let digest = hash_token(token);
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.active_hashes.remove(&digest);
        guard.revoked_hashes.insert(digest);
    }

    pub fn verify(&self, token: &str) -> Result<(), HubError> {
        if token.is_empty() {
            return Err(HubError::Unauthorized);
        }
        let candidate = hash_token(token);
        let Ok(guard) = self.inner.read() else {
            return Err(HubError::Unauthorized);
        };
        if guard.revoked_hashes.contains(&candidate) {
            return Err(HubError::Unauthorized);
        }
        let mut matched = 0_u8;
        for stored in &guard.active_hashes {
            matched |= constant_time_eq(stored, &candidate);
        }
        if matched == 1 {
            Ok(())
        } else {
            Err(HubError::Unauthorized)
        }
    }
}

fn hash_token(token: &str) -> [u8; 32] {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> u8 {
    let mut diff = 0_u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    u8::from(diff == 0)
}
