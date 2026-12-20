//! 256-bit authenticated encryption at rest using `AES-256-GCM`.

use std::fmt;
use std::hint::black_box;
use std::sync::atomic::{Ordering, compiler_fence};

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use aws_lc_rs::rand;

use crate::PqError;

/// Version prefix byte for payloads produced by [`SealKey::seal`].
pub const SEAL_VERSION: u8 = 0x01;
/// Key length in bytes for AES-256-GCM.
pub const SEAL_KEY_LEN: usize = 32;
/// Random nonce length in bytes for AES-256-GCM.
pub const SEAL_NONCE_LEN: usize = NONCE_LEN;
/// Authentication tag length in bytes for AES-256-GCM.
pub const SEAL_TAG_LEN: usize = 16;

const HEADER_LEN: usize = 1 + SEAL_NONCE_LEN;
const MIN_SEALED_LEN: usize = HEADER_LEN + SEAL_TAG_LEN;

/// 256-bit post-quantum-safe authenticated encryption key for data at rest.
///
/// Raw key bytes are scrubbed after key schedule initialization, and AWS-LC
/// clears its `EVP_AEAD_CTX` key schedule when dropped.
pub struct SealKey {
    key: LessSafeKey,
}

impl fmt::Debug for SealKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealKey([REDACTED])")
    }
}

impl SealKey {
    /// Generates a fresh random 256-bit key from the operating system CSPRNG.
    pub fn generate() -> Result<Self, PqError> {
        let mut raw = [0u8; SEAL_KEY_LEN];
        let result = rand::fill(&mut raw)
            .map_err(|_| PqError::RandomGenerationFailed)
            .and_then(|()| Self::from_slice(&raw));
        wipe_bytes(&mut raw);
        result
    }

    /// Wraps a 32-byte AES-256 key and scrubs the local byte copy before
    /// returning.
    pub fn from_bytes(mut bytes: [u8; SEAL_KEY_LEN]) -> Result<Self, PqError> {
        let result = Self::from_slice(&bytes);
        wipe_bytes(&mut bytes);
        result
    }

    fn from_slice(bytes: &[u8]) -> Result<Self, PqError> {
        let unbound = UnboundKey::new(&AES_256_GCM, bytes).map_err(|_| PqError::InvalidKey)?;
        Ok(Self {
            key: LessSafeKey::new(unbound),
        })
    }

    /// Encrypts and authenticates `plaintext` under `aad`.
    ///
    /// Wire format:
    /// `version (0x01) || 12-byte random nonce || ciphertext || 16-byte GCM tag`.
    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, PqError> {
        let total_len = plaintext
            .len()
            .checked_add(MIN_SEALED_LEN)
            .ok_or(PqError::EncryptFailed)?;

        let mut nonce_bytes = [0u8; SEAL_NONCE_LEN];
        rand::fill(&mut nonce_bytes).map_err(|_| PqError::RandomGenerationFailed)?;

        let mut out = Vec::with_capacity(total_len);
        out.push(SEAL_VERSION);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(plaintext);

        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let tag =
            match self
                .key
                .seal_in_place_separate_tag(nonce, Aad::from(aad), &mut out[HEADER_LEN..])
            {
                Ok(tag) => tag,
                Err(_) => {
                    wipe_bytes(&mut out[HEADER_LEN..]);
                    return Err(PqError::EncryptFailed);
                }
            };
        out.extend_from_slice(tag.as_ref());
        Ok(out)
    }

    /// Authenticates and decrypts a payload produced by [`Self::seal`].
    pub fn open(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, PqError> {
        if sealed.len() < MIN_SEALED_LEN {
            return Err(PqError::CiphertextTooShort);
        }
        let version = sealed[0];
        if version != SEAL_VERSION {
            return Err(PqError::UnsupportedVersion(version));
        }

        let nonce = Nonce::try_assume_unique_for_key(&sealed[1..HEADER_LEN])
            .map_err(|_| PqError::DecryptFailed)?;

        let mut buffer = sealed[HEADER_LEN..].to_vec();
        let plaintext_len = match self.key.open_in_place(nonce, Aad::from(aad), &mut buffer) {
            Ok(plaintext) => plaintext.len(),
            Err(_) => {
                wipe_bytes(&mut buffer);
                return Err(PqError::DecryptFailed);
            }
        };
        buffer.truncate(plaintext_len);
        Ok(buffer)
    }
}

fn wipe_bytes(buf: &mut [u8]) {
    buf.fill(0);
    compiler_fence(Ordering::SeqCst);
    let _ = black_box(buf);
}
