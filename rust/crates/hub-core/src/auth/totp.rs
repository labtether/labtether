//! Six-digit codes of authenticator apps (RFC 6238) and recovery codes.

use aws_lc_rs::{constant_time, hmac, rand};
use data_encoding::{BASE32_NOPAD, HEXLOWER};
use labtether_hub_db::pg_sign_in::RecoveryCode;
use url::Url;

use super::AuthError;
use super::service::hash_secret_hex;

/// Name an authenticator app shows for this Hub's codes.
const ISSUER: &str = "LabTether";
const KEY_BYTES: usize = 20;
const STEP_SECS: i64 = 30;
/// Codes of this many steps before and after now are right, for clocks that differ.
const SKEW_STEPS: i64 = 1;
const DIGITS: usize = 6;
pub const RECOVERY_CODES: usize = 8;
const RECOVERY_BYTES: usize = 8;

/// Makes a new key, in the base32 form that people can type into an app.
pub fn new_key() -> Result<String, AuthError> {
    let mut bytes = [0_u8; KEY_BYTES];
    rand::fill(&mut bytes).map_err(|_| AuthError::CryptoFailed)?;
    Ok(BASE32_NOPAD.encode(&bytes))
}

/// The address an app reads from the QR code.
pub fn app_uri(username: &str, key: &str) -> String {
    let mut uri = Url::parse("otpauth://totp/").expect("fixed address");
    let name: String = username.chars().take(64).collect();
    uri.set_path(&format!("/{ISSUER}:{name}"));
    uri.query_pairs_mut()
        .append_pair("secret", key)
        .append_pair("issuer", ISSUER);
    uri.into()
}

/// What was typed, without the spaces that apps and people put between the digits.
pub fn tidy(typed: &str) -> String {
    let typed = typed.chars().filter(|c| !c.is_whitespace());
    typed.take(64).collect::<String>().to_ascii_lowercase()
}

/// Whether a tidied code is one from an app and not a recovery code.
pub fn is_app_code(code: &str) -> bool {
    code.len() == DIGITS && code.bytes().all(|b| b.is_ascii_digit())
}

/// Returns the time step `code` belongs to when it is right around `now`.
pub fn matching_step(key: &str, code: &str, now: i64) -> Option<i64> {
    let key = signing_key(key)?;
    let current = now.div_euclid(STEP_SECS);
    let steps = current - SKEW_STEPS..=current + SKEW_STEPS;
    // Every step is compared, so the time does not tell which one was near.
    steps.fold(None, |found, step| {
        let expected = code_at(&key, step);
        let same = constant_time::verify_slices_are_equal(expected.as_bytes(), code.as_bytes());
        if same.is_ok() { Some(step) } else { found }
    })
}

/// The code an app shows for `key` at `now`.
pub fn code_at_time(key: &str, now: i64) -> Option<String> {
    Some(code_at(&signing_key(key)?, now.div_euclid(STEP_SECS)))
}

fn signing_key(key: &str) -> Option<hmac::Key> {
    let key = BASE32_NOPAD.decode(key.as_bytes()).ok()?;
    Some(hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &key))
}

fn code_at(key: &hmac::Key, step: i64) -> String {
    let digest = hmac::sign(key, &step.to_be_bytes());
    let digest = digest.as_ref();
    let start = usize::from(digest[digest.len() - 1] & 0x0f);
    let mut word = [0_u8; 4];
    word.copy_from_slice(&digest[start..start + 4]);
    let number = u32::from_be_bytes(word) & 0x7fff_ffff;
    format!("{:06}", number % 1_000_000)
}

/// Makes new recovery codes such as `4f9c02ab-77de1c30`, and the hashes to store.
pub fn new_recovery_codes(user_id: &str) -> Result<(Vec<String>, Vec<RecoveryCode>), AuthError> {
    let mut codes = Vec::with_capacity(RECOVERY_CODES);
    for _ in 0..RECOVERY_CODES {
        let mut bytes = [0_u8; RECOVERY_BYTES];
        rand::fill(&mut bytes).map_err(|_| AuthError::CryptoFailed)?;
        let hex = HEXLOWER.encode(&bytes);
        let (first, second) = hex.split_at(RECOVERY_BYTES);
        codes.push(format!("{first}-{second}"));
    }
    let hashes = codes.iter().map(|code| RecoveryCode {
        hash: recovery_hash(user_id, code),
        used_unix: None,
    });
    let hashes = hashes.collect();
    Ok((codes, hashes))
}

/// Finds an unused recovery code. The dash may be missing.
pub fn matching_recovery_code(user_id: &str, code: &str, codes: &[RecoveryCode]) -> Option<usize> {
    let hash = recovery_hash(user_id, code);
    let unused = codes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.used_unix.is_none());
    unused.fold(None, |found, (index, stored)| {
        let same = constant_time::verify_slices_are_equal(stored.hash.as_bytes(), hash.as_bytes());
        if same.is_ok() { Some(index) } else { found }
    })
}

/// The codes are 64 random bits, so a fast hash is enough. The user id keeps the stored code
/// of one account from working for another.
fn recovery_hash(user_id: &str, code: &str) -> String {
    let code: String = code.chars().filter(|c| *c != '-').collect();
    hash_secret_hex(&format!("recovery-code:{user_id}:{code}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key of the test values in RFC 6238, appendix B.
    const RFC_KEY: &[u8] = b"12345678901234567890";

    /// Risk: codes differ from those in an authenticator app, so nobody gets in.
    #[test]
    fn codes_match_the_rfc_and_are_right_for_one_step_around_now() {
        let key = BASE32_NOPAD.encode(RFC_KEY);
        for (now, code) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (20_000_000_000, "353130"),
        ] {
            let step = now / 30;
            assert_eq!(matching_step(&key, code, now), Some(step), "{code}");
            assert_eq!(matching_step(&key, code, now + 30), Some(step));
            assert_eq!(matching_step(&key, code, now + 60), None);
        }
        let uri = app_uri("demo user", &key);
        assert_eq!(
            uri,
            format!("otpauth://totp/LabTether:demo%20user?secret={key}&issuer=LabTether")
        );
    }

    /// Risk: a used recovery code, or one of another account, still works.
    #[test]
    fn a_recovery_code_belongs_to_one_account_and_is_used_once() {
        let (codes, mut stored) = new_recovery_codes("usr_1").expect("codes");
        let typed = tidy(&codes[2].replace('-', " ").to_ascii_uppercase());
        assert_eq!(matching_recovery_code("usr_1", &typed, &stored), Some(2));
        assert_eq!(matching_recovery_code("usr_2", &typed, &stored), None);
        stored[2].used_unix = Some(1);
        assert_eq!(matching_recovery_code("usr_1", &typed, &stored), None);
    }
}
