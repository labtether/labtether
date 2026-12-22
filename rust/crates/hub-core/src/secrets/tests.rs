//! Unit tests for secret encryption at rest, AAD binding, rotation, enrollment, and certificates.

use data_encoding::BASE64URL_NOPAD;
use labtether_pq_crypto::{PqError, SealKey};
use sha2::{Digest, Sha256};

use super::{EnrollmentManager, SecretVault, SecretsError, secret_aad};

fn fp(byte: u8) -> String {
    [byte; 32]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

/// Risk: secrets stored at rest could fail to decrypt accurately, leak plaintext
/// through metadata or Debug formatting, or reuse nonces across writes.
#[test]
fn secret_vault_round_trips_and_redacts_secret_material() {
    let vault = SecretVault::generate().expect("generate vault");
    let first = vault
        .put_secret("credentials", "ssh-key-1", b"alpha-secret", 1_000)
        .expect("put secret");
    assert_eq!(first.version, 1);
    assert_eq!(first.created_unix, 1_000);
    assert_eq!(first.updated_unix, 1_000);

    assert_eq!(
        vault.get_secret("credentials", "ssh-key-1").unwrap(),
        b"alpha-secret"
    );
    let ct_v1 = vault.raw_ciphertext_for_test("credentials", "ssh-key-1");

    let second = vault
        .put_secret("credentials", "ssh-key-1", b"alpha-secret", 1_050)
        .expect("update secret");
    assert_eq!(second.version, 2);
    assert_eq!(second.created_unix, 1_000);
    assert_eq!(second.updated_unix, 1_050);

    let ct_v2 = vault.raw_ciphertext_for_test("credentials", "ssh-key-1");
    assert_ne!(ct_v1, ct_v2);

    let meta = vault.list_metadata();
    assert_eq!(meta, vec![second]);
    let vault_debug = format!("{vault:?}");
    assert!(!vault_debug.contains("alpha-secret"));
    assert!(vault_debug.contains("[REDACTED]"));

    vault
        .put_secret("integrations", "empty-value", b"", 1_100)
        .expect("empty plaintext allowed");
    assert_eq!(
        vault.get_secret("integrations", "empty-value").unwrap(),
        Vec::<u8>::new()
    );

    vault
        .delete_secret("credentials", "ssh-key-1")
        .expect("delete existing");
    assert!(matches!(
        vault.get_secret("credentials", "ssh-key-1"),
        Err(SecretsError::NotFound(_))
    ));
    assert!(matches!(
        vault.delete_secret("credentials", "ssh-key-1"),
        Err(SecretsError::NotFound(_))
    ));
}

/// Risk: copying ciphertext across rows (different name, scope, or version)
/// could silently return another secret's plaintext without AAD binding.
#[test]
fn secret_vault_rejects_cross_name_scope_and_version_ciphertext_swaps() {
    let key_bytes = [0x42_u8; 32];
    let vault = SecretVault::new(SealKey::from_bytes(key_bytes).unwrap());
    vault
        .put_secret("scope-a", "name-1", b"row-one-secret", 100)
        .expect("put row 1");
    let stolen = vault.raw_ciphertext_for_test("scope-a", "name-1");

    // Verify exact AAD string matches the required contract.
    let expected_aad = "labtether:secret:v1:scope-a:name-1:v1";
    assert_eq!(secret_aad("scope-a", "name-1", 1).unwrap(), expected_aad);
    let raw_key = SealKey::from_bytes(key_bytes).unwrap();
    assert_eq!(
        raw_key.open(expected_aad.as_bytes(), &stolen).unwrap(),
        b"row-one-secret"
    );

    // Cross-name swap.
    vault.overwrite_raw_for_test("scope-a", "name-2", 1, stolen.clone());
    assert!(matches!(
        vault.get_secret("scope-a", "name-2"),
        Err(SecretsError::Crypto(PqError::DecryptFailed))
    ));

    // Cross-scope swap.
    vault.overwrite_raw_for_test("scope-b", "name-1", 1, stolen.clone());
    assert!(matches!(
        vault.get_secret("scope-b", "name-1"),
        Err(SecretsError::Crypto(PqError::DecryptFailed))
    ));

    // Cross-version swap.
    vault.overwrite_raw_for_test("scope-a", "name-1", 2, stolen.clone());
    assert!(matches!(
        vault.get_secret("scope-a", "name-1"),
        Err(SecretsError::Crypto(PqError::DecryptFailed))
    ));

    // Tampered ciphertext byte.
    let mut tampered = stolen;
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    vault.overwrite_raw_for_test("scope-a", "name-1", 1, tampered);
    assert!(matches!(
        vault.get_secret("scope-a", "name-1"),
        Err(SecretsError::Crypto(PqError::DecryptFailed))
    ));
}

/// Risk: colons in scope or name would create colliding AAD strings between
/// distinct rows (for example `("a:b", "c")` vs `("a", "b:c")`).
#[test]
fn secret_aad_rejects_delimiter_and_whitespace_ambiguity() {
    assert!(secret_aad("a:b", "c", 1).is_err());
    assert!(secret_aad("a", "b:c", 1).is_err());
    assert!(secret_aad(" scope", "name", 1).is_err());
    assert!(secret_aad("scope", "name ", 1).is_err());
    assert!(secret_aad("", "name", 1).is_err());
    assert!(secret_aad("scope", "name", 0).is_err());
}

/// Risk: partial master key rotation leaves some secrets unreadable under the
/// new key or keeps old ciphertexts readable with a compromised old key.
#[test]
fn rotate_master_key_reencrypts_all_entries_atomically() {
    let old_bytes = [0x11_u8; 32];
    let new_bytes = [0x22_u8; 32];
    let vault = SecretVault::new(SealKey::from_bytes(old_bytes).unwrap());

    vault
        .put_secret("credentials", "item-a", b"secret-a", 10)
        .expect("put a");
    vault
        .put_secret("integrations", "item-b", b"secret-b", 20)
        .expect("put b");
    let before_a = vault.raw_ciphertext_for_test("credentials", "item-a");
    let before_meta = vault.list_metadata();

    let rotated = vault
        .rotate_master_key(SealKey::from_bytes(new_bytes).unwrap())
        .expect("rotate key");
    assert_eq!(rotated, 2);
    assert_eq!(vault.list_metadata(), before_meta);
    assert_eq!(
        vault.get_secret("credentials", "item-a").unwrap(),
        b"secret-a"
    );
    assert_eq!(
        vault.get_secret("integrations", "item-b").unwrap(),
        b"secret-b"
    );

    let after_a = vault.raw_ciphertext_for_test("credentials", "item-a");
    assert_ne!(before_a, after_a);
    let old_key = SealKey::from_bytes(old_bytes).unwrap();
    let aad_a = secret_aad("credentials", "item-a", 1).unwrap();
    assert!(matches!(
        old_key.open(aad_a.as_bytes(), &after_a),
        Err(PqError::DecryptFailed)
    ));

    // A corrupted entry must abort rotation without swapping the active key.
    vault.overwrite_raw_for_test("credentials", "corrupt", 1, vec![0x01; 32]);
    let third_key = SealKey::from_bytes([0x33_u8; 32]).unwrap();
    assert!(matches!(
        vault.rotate_master_key(third_key),
        Err(SecretsError::Crypto(PqError::DecryptFailed))
    ));
    assert_eq!(
        vault.get_secret("credentials", "item-a").unwrap(),
        b"secret-a"
    );
    assert_eq!(
        vault.get_secret("integrations", "item-b").unwrap(),
        b"secret-b"
    );
}

/// Risk: storing plaintext enrollment tokens, leaking hashes in Debug, or
/// allowing replay of a single-use token enables unauthorized agent enrollment.
#[test]
fn enrollment_token_is_hashed_and_single_use() {
    let mgr = EnrollmentManager::new();
    let (token, record) = mgr
        .issue_token("edge-node", "admin-1", 300, 1_000)
        .expect("issue token");

    let decoded = BASE64URL_NOPAD.decode(token.as_bytes()).expect("base64url");
    assert_eq!(decoded.len(), 32);

    let expected_hash = Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    assert_eq!(record.token_hash, expected_hash);
    assert_ne!(record.token_hash, token);

    let debug_text = format!("{record:?}");
    assert!(!debug_text.contains(&token));
    assert!(!debug_text.contains(&record.token_hash));
    assert!(debug_text.contains("[REDACTED]"));

    let cert = mgr
        .redeem_token(
            &token,
            "Node-01",
            &fp(0xaa),
            "CN=node-01",
            900,
            2_000,
            1_100,
        )
        .expect("first redeem succeeds");
    assert_eq!(cert.asset_id, "node-01");
    assert_eq!(cert.fingerprint_sha256, fp(0xaa));
    assert!(!cert.revoked);

    // Replay must fail immediately.
    assert!(matches!(
        mgr.redeem_token(
            &token,
            "node-02",
            &fp(0xbb),
            "CN=node-02",
            900,
            2_000,
            1_105
        ),
        Err(SecretsError::TokenAlreadyUsed)
    ));

    let tokens = mgr.list_tokens();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].used_unix, Some(1_100));
    assert_eq!(tokens[0].used_by_asset_id.as_deref(), Some("node-01"));
}

/// Risk: expired, revoked, or unknown enrollment tokens could still register
/// rogue agents.
#[test]
fn enrollment_rejects_expired_revoked_and_unknown_tokens() {
    let mgr = EnrollmentManager::new();
    let (expiring, _) = mgr
        .issue_token("short-lived", "admin-1", 60, 1_000)
        .expect("issue expiring");
    assert!(matches!(
        mgr.redeem_token(
            &expiring,
            "node-01",
            &fp(0x10),
            "CN=node-01",
            1_000,
            2_000,
            1_060,
        ),
        Err(SecretsError::TokenExpired)
    ));

    let (revoked_tok, revoked_rec) = mgr
        .issue_token("revoked", "admin-1", 600, 1_000)
        .expect("issue revocable");
    mgr.revoke_token(&revoked_rec.id, 1_700_000_000)
        .expect("revoke token");
    assert!(matches!(
        mgr.redeem_token(
            &revoked_tok,
            "node-02",
            &fp(0x20),
            "CN=node-02",
            1_000,
            2_000,
            1_010,
        ),
        Err(SecretsError::TokenRevoked)
    ));

    assert!(matches!(
        mgr.redeem_token(
            "not-a-real-token",
            "node-03",
            &fp(0x30),
            "CN=node-03",
            1_000,
            2_000,
            1_010,
        ),
        Err(SecretsError::InvalidToken)
    ));
}

/// Risk: duplicate fingerprints across assets, mismatched fingerprints,
/// out-of-window certificates, or revoked certificates could impersonate agents.
#[test]
fn agent_certificate_verification_and_revocation() {
    let mgr = EnrollmentManager::new();
    let (tok_a, _) = mgr
        .issue_token("nas01", "admin-1", 300, 1_000)
        .expect("issue a");
    let (tok_b, _) = mgr
        .issue_token("nas02", "admin-1", 300, 1_000)
        .expect("issue b");

    mgr.redeem_token(&tok_a, "nas01", &fp(0xab), "CN=nas01", 1_000, 2_000, 1_010)
        .expect("enroll nas01");

    // Duplicate fingerprint on a different asset must fail without consuming tok_b.
    assert!(matches!(
        mgr.redeem_token(&tok_b, "nas02", &fp(0xab), "CN=nas02", 1_000, 2_000, 1_010),
        Err(SecretsError::DuplicateFingerprint)
    ));
    mgr.redeem_token(&tok_b, "nas02", &fp(0xcd), "CN=nas02", 1_000, 2_000, 1_010)
        .expect("tok_b remains usable");

    // Valid uppercase prefixed fingerprint with colons matches canonically.
    let formatted = format!(
        "SHA256:{}",
        fp(0xab)
            .as_bytes()
            .chunks(2)
            .map(|pair| std::str::from_utf8(pair).unwrap().to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join(":")
    );
    assert!(mgr.verify_agent_cert("NAS01", &formatted, 1_500).is_ok());

    assert!(matches!(
        mgr.verify_agent_cert("nas01", &fp(0xcd), 1_500),
        Err(SecretsError::FingerprintMismatch)
    ));
    assert!(matches!(
        mgr.verify_agent_cert("nas01", &fp(0xab), 999),
        Err(SecretsError::CertificateNotYetValid)
    ));
    assert!(matches!(
        mgr.verify_agent_cert("nas01", &fp(0xab), 2_000),
        Err(SecretsError::CertificateExpired)
    ));

    let revoked = mgr.revoke_agent_cert("nas01", 1_600).expect("revoke cert");
    assert!(revoked.revoked);
    assert_eq!(revoked.revoked_unix, Some(1_600));
    assert!(matches!(
        mgr.verify_agent_cert("nas01", &fp(0xab), 1_600),
        Err(SecretsError::CertificateRevoked)
    ));

    // Repeated revocation keeps the original timestamp.
    let revoked_again = mgr.revoke_agent_cert("nas01", 1_700).expect("re-revoke");
    assert_eq!(revoked_again.revoked_unix, Some(1_600));
    assert_eq!(mgr.list_certificates().len(), 2);
}
