//! PBKDF2-HMAC-SHA256 password hashing and constant-time verification via `aws-lc-rs`.

use std::fmt;
use std::hint::black_box;
use std::num::NonZeroU32;
use std::sync::atomic::{Ordering, compiler_fence};

use aws_lc_rs::{constant_time, digest, pbkdf2, rand};
use data_encoding::BASE64URL_NOPAD;

use super::{AuthError, MIN_PASSWORD_CHARS, old_password};

/// Minimum PBKDF2-HMAC-SHA256 iteration count (OWASP recommendation).
pub const PBKDF2_ITERATIONS: u32 = 210_000;
/// Salt size in bytes generated from the OS CSPRNG.
pub const SALT_LEN: usize = 16;
/// Derived key size in bytes (SHA-256 output length).
pub const DERIVED_KEY_LEN: usize = digest::SHA256_OUTPUT_LEN;

const FORMAT_PREFIX: &str = "pbkdf2-sha256";
pub(super) const MAX_PASSWORD_LEN: usize = 1024;
const DUMMY_SALT: [u8; SALT_LEN] = [
    0x4c, 0x54, 0x64, 0x75, 0x6d, 0x6d, 0x79, 0x53, 0x61, 0x6c, 0x74, 0x56, 0x31, 0x00, 0x5a, 0xa5,
];
const DUMMY_EXPECTED: [u8; DERIVED_KEY_LEN] = [0_u8; DERIVED_KEY_LEN];

/// Encoded PBKDF2-HMAC-SHA256 password hash (`pbkdf2-sha256$<iter>$<salt>$<dk>`).
///
/// Its `Debug` implementation redacts the stored digest.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordHash {
    encoded: String,
}

impl fmt::Debug for PasswordHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PasswordHash([REDACTED])")
    }
}

impl PasswordHash {
    /// Hashes `password` with PBKDF2-HMAC-SHA256, [`PBKDF2_ITERATIONS`], and a 16-byte random salt.
    pub fn hash_password(password: &str) -> Result<Self, AuthError> {
        let iterations = NonZeroU32::new(PBKDF2_ITERATIONS).ok_or(AuthError::CryptoFailed)?;
        Self::hash_password_with_iterations(password, iterations)
    }

    /// Hashes `password` using an explicit iteration count at or above [`PBKDF2_ITERATIONS`].
    pub fn hash_password_with_iterations(
        password: &str,
        iterations: NonZeroU32,
    ) -> Result<Self, AuthError> {
        validate_password_input(password)?;
        if iterations.get() < PBKDF2_ITERATIONS {
            return Err(AuthError::InvalidPassword(
                "iteration count below minimum 210000",
            ));
        }

        let mut salt = [0_u8; SALT_LEN];
        rand::fill(&mut salt).map_err(|_| AuthError::CryptoFailed)?;

        let mut derived = [0_u8; DERIVED_KEY_LEN];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            iterations,
            &salt,
            password.as_bytes(),
            &mut derived,
        );

        let encoded = format!(
            "{FORMAT_PREFIX}${}${}${}",
            iterations.get(),
            BASE64URL_NOPAD.encode(&salt),
            BASE64URL_NOPAD.encode(&derived),
        );
        wipe_bytes(&mut derived);
        Ok(Self { encoded })
    }

    /// Validates and wraps an encoded password hash loaded from storage.
    pub fn parse(encoded: &str) -> Result<Self, AuthError> {
        if !old_password::is_bcrypt(encoded) {
            let _ = parse_components(encoded)?;
        }
        Ok(Self {
            encoded: encoded.to_owned(),
        })
    }

    /// Returns the encoded string suitable for storing in `users.password_hash`.
    pub fn as_str(&self) -> &str {
        &self.encoded
    }

    /// Verifies `password` in constant time against this hash.
    pub fn verify_password(&self, password: &str) -> bool {
        if password.is_empty() || password.len() > MAX_PASSWORD_LEN {
            return false;
        }
        if old_password::is_bcrypt(&self.encoded) {
            return old_password::verify(password, &self.encoded);
        }
        let Ok(parsed) = parse_components(&self.encoded) else {
            return false;
        };
        let mut derived = [0_u8; DERIVED_KEY_LEN];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            parsed.iterations,
            &parsed.salt,
            password.as_bytes(),
            &mut derived,
        );
        let ok = constant_time::verify_slices_are_equal(&derived, &parsed.expected).is_ok();
        wipe_bytes(&mut derived);
        ok
    }
}

/// Hashes the password of a new account, or a new password of an existing one, when it
/// follows the rules. This is slow.
pub fn hash_new_password(password: &str) -> Result<PasswordHash, AuthError> {
    check_new_password(password)?;
    PasswordHash::hash_password(password)
}

/// The rules for a password that somebody chooses.
pub fn check_new_password(password: &str) -> Result<(), AuthError> {
    validate_password_input(password)?;
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AuthError::InvalidPassword("use at least 8 characters"));
    }
    Ok(())
}

/// Runs one full PBKDF2-HMAC-SHA256 comparison and always returns `false`.
///
/// Used when a username does not exist to equalize verification timing.
pub fn verify_dummy_password(password: &str) -> bool {
    let Some(iterations) = NonZeroU32::new(PBKDF2_ITERATIONS) else {
        return false;
    };
    let input = if password.len() > MAX_PASSWORD_LEN {
        &password.as_bytes()[..MAX_PASSWORD_LEN]
    } else {
        password.as_bytes()
    };
    let mut derived = [0_u8; DERIVED_KEY_LEN];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        &DUMMY_SALT,
        input,
        &mut derived,
    );
    let _ = constant_time::verify_slices_are_equal(&derived, &DUMMY_EXPECTED);
    wipe_bytes(&mut derived);
    false
}

struct ParsedHash {
    iterations: NonZeroU32,
    salt: Vec<u8>,
    expected: [u8; DERIVED_KEY_LEN],
}

fn parse_components(encoded: &str) -> Result<ParsedHash, AuthError> {
    let mut parts = encoded.split('$');
    let prefix = parts.next().ok_or(AuthError::InvalidPasswordHash)?;
    let iter_str = parts.next().ok_or(AuthError::InvalidPasswordHash)?;
    let salt_b64 = parts.next().ok_or(AuthError::InvalidPasswordHash)?;
    let dk_b64 = parts.next().ok_or(AuthError::InvalidPasswordHash)?;
    if parts.next().is_some() || prefix != FORMAT_PREFIX {
        return Err(AuthError::InvalidPasswordHash);
    }

    let iter_val: u32 = iter_str
        .parse()
        .map_err(|_| AuthError::InvalidPasswordHash)?;
    if iter_val < PBKDF2_ITERATIONS {
        return Err(AuthError::InvalidPasswordHash);
    }
    let iterations = NonZeroU32::new(iter_val).ok_or(AuthError::InvalidPasswordHash)?;

    let salt = BASE64URL_NOPAD
        .decode(salt_b64.as_bytes())
        .map_err(|_| AuthError::InvalidPasswordHash)?;
    if salt.len() < SALT_LEN {
        return Err(AuthError::InvalidPasswordHash);
    }

    let dk = BASE64URL_NOPAD
        .decode(dk_b64.as_bytes())
        .map_err(|_| AuthError::InvalidPasswordHash)?;
    if dk.len() != DERIVED_KEY_LEN {
        return Err(AuthError::InvalidPasswordHash);
    }
    let mut expected = [0_u8; DERIVED_KEY_LEN];
    expected.copy_from_slice(&dk);
    Ok(ParsedHash {
        iterations,
        salt,
        expected,
    })
}

fn validate_password_input(password: &str) -> Result<(), AuthError> {
    if password.is_empty() {
        return Err(AuthError::InvalidPassword("must not be empty"));
    }
    if password.len() > MAX_PASSWORD_LEN {
        return Err(AuthError::InvalidPassword("must be at most 1024 bytes"));
    }
    Ok(())
}

fn wipe_bytes(buf: &mut [u8]) {
    buf.fill(0);
    compiler_fence(Ordering::SeqCst);
    let _ = black_box(buf);
}
