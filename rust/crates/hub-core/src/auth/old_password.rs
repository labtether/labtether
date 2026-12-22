//! Passwords from LabTether 2.x, which kept them as bcrypt hashes. They keep working after
//! a move; a new password is stored in the format of this version.

/// Every bcrypt hash has this length.
const LEN: usize = 60;
/// More rounds than this keep a request waiting for many seconds.
const COSTS: std::ops::RangeInclusive<u32> = 4..=15;
/// bcrypt ignores what comes after, so LabTether 2.x refused longer passwords.
const MAX_PASSWORD_BYTES: usize = 72;

/// Whether `encoded` is a bcrypt hash that this Hub can check.
pub(super) fn is_bcrypt(encoded: &str) -> bool {
    let body = ["$2a$", "$2b$", "$2y$"]
        .iter()
        .find_map(|start| encoded.strip_prefix(start));
    let Some((cost, digest)) = body.and_then(|body| body.split_once('$')) else {
        return false;
    };
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'/';
    encoded.len() == LEN
        && cost.len() == 2
        && cost.parse().is_ok_and(|cost: u32| COSTS.contains(&cost))
        && digest.bytes().all(allowed)
}

pub(super) fn verify(password: &str, encoded: &str) -> bool {
    password.len() <= MAX_PASSWORD_BYTES && bcrypt::verify(password, encoded).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use crate::auth::PasswordHash;

    /// Risk: after the move nobody can sign in, or a wrong or cut-off password is accepted.
    #[test]
    fn a_password_from_labtether_2_still_works() {
        // The published example hash of this password, with the cost that LabTether 2.0 uses.
        let known = "$2a$12$R9h/cIPz0gi.URNNX3kh2OPST9/PgBkqquzi.Ss7KIUgO2t0jWMUW";
        let hash = PasswordHash::parse(known).unwrap();
        assert!(hash.verify_password("abc123xyz"));
        assert!(!hash.verify_password("wrong"));
        assert!(!hash.verify_password(""));

        let longest = "a".repeat(72);
        let made = bcrypt::hash(&longest, 4).unwrap();
        let hash = PasswordHash::parse(&made).unwrap();
        assert!(hash.verify_password(&longest));
        assert!(!hash.verify_password(&format!("{longest}b")));

        for broken in ["$2a$10$short", "$2x$", "$2a$31$N9qo8uLOickgx2ZMRZoMye"] {
            assert!(PasswordHash::parse(broken).is_err(), "{broken}");
        }
        let endless = known.replacen("$12$", "$31$", 1);
        assert!(PasswordHash::parse(&endless).is_err());
    }
}
