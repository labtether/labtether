//! Live PostgreSQL round-trip integration tests for `PgSecretsRepo`.

use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_secrets::{
    PgEnrollmentTokenRow, PgSecretRow, PgSecretsError, PgSecretsRepo,
};
use sqlx::Postgres;

const FP_NODE_01: &str = "0101010101010101010101010101010101010101010101010101010101010101";
const FP_NODE_01_NEW: &str = "0202020202020202020202020202020202020202020202020202020202020202";
const FP_NODE_02: &str = "0303030303030303030303030303030303030303030303030303030303030303";

/// Risk: logging or serializing secret rows could leak ciphertext bytes or token hashes.
#[test]
fn debug_and_json_redact_sensitive_fields() {
    let secret = PgSecretRow {
        scope: "hub".to_owned(),
        name: "api-key".to_owned(),
        version: 1,
        ciphertext: b"super-secret-bytes".to_vec(),
        created_unix: 100,
        updated_unix: 100,
    };
    let secret_dbg = format!("{secret:?}");
    assert!(secret_dbg.contains("[REDACTED]"));
    assert!(!secret_dbg.contains("115, 117"));
    let secret_json = serde_json::to_string(&secret).expect("serialize secret");
    assert!(!secret_json.contains("ciphertext"));

    let token = sample_token("tok-01", "deadbeefcafebabe", 100, 200);
    let token_dbg = format!("{token:?}");
    assert!(token_dbg.contains("[REDACTED]"));
    assert!(!token_dbg.contains("deadbeefcafebabe"));
    let token_json = serde_json::to_string(&token).expect("serialize token");
    assert!(!token_json.contains("deadbeefcafebabe"));
    assert!(!token_json.contains("token_hash"));
}

/// Risk: secret vault persistence, atomic master-key rotation, single-use enrollment token
/// redemption, or certificate revocation could violate schema constraints or fail to roll back
/// on real PostgreSQL.
#[tokio::test]
async fn pg_secrets_tokens_and_certs_round_trip() {
    let database_url = std::env::var("LABTETHER_TEST_DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let Some(database_url) = database_url else {
        eprintln!("skipping pg_secrets_roundtrip: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let store = PostgresStore::connect_and_migrate(&database_url)
        .await
        .expect("connect and run migrations");
    let repo = PgSecretsRepo::new(store.pool().clone());
    truncate_secret_tables(repo.pool()).await;

    verify_secrets_and_rotation(&repo).await;
    verify_enrollment_and_certs(&repo).await;

    truncate_secret_tables(repo.pool()).await;
}

async fn verify_secrets_and_rotation(repo: &PgSecretsRepo) {
    assert!(matches!(
        repo.upsert_secret("hub", "token", 0, b"ct", 100).await,
        Err(PgSecretsError::InvalidInput(_))
    ));
    assert!(matches!(
        repo.upsert_secret("hub", "token", 1, b"", 100).await,
        Err(PgSecretsError::InvalidInput(_))
    ));
    assert!(matches!(
        repo.upsert_secret("   ", "token", 1, b"ct", 100).await,
        Err(PgSecretsError::InvalidInput(_))
    ));

    let inserted = repo
        .upsert_secret("hub", "webhook", 1, b"ct-webhook-v1", 1_700_000_001)
        .await
        .expect("insert webhook secret");
    assert_eq!(inserted.created_unix, 1_700_000_001);
    assert_eq!(inserted.updated_unix, 1_700_000_001);

    let updated = repo
        .upsert_secret("hub", "webhook", 2, b"ct-webhook-v2", 1_700_000_010)
        .await
        .expect("update webhook secret");
    assert_eq!(updated.version, 2);
    assert_eq!(updated.created_unix, 1_700_000_001);
    assert_eq!(updated.updated_unix, 1_700_000_010);

    repo.upsert_secret("connectors", "nas01", 1, b"ct-nas-v1", 1_700_000_005)
        .await
        .expect("insert nas01 secret");

    let fetched = repo
        .get_secret("hub", "webhook")
        .await
        .expect("get secret")
        .expect("secret present");
    assert_eq!(fetched.version, 2);
    assert_eq!(fetched.ciphertext, b"ct-webhook-v2");
    assert!(
        repo.get_secret("hub", "missing")
            .await
            .expect("get missing")
            .is_none()
    );

    let meta = repo.list_secret_metadata().await.expect("list metadata");
    assert_eq!(meta.len(), 2);
    assert_eq!(
        (meta[0].scope.as_str(), meta[0].name.as_str()),
        ("connectors", "nas01")
    );
    assert_eq!(
        (meta[1].scope.as_str(), meta[1].name.as_str()),
        ("hub", "webhook")
    );

    // Empty ciphertext fails before commit without altering stored rows.
    assert!(matches!(
        repo.replace_all_ciphertexts(
            &[
                (
                    "connectors".to_owned(),
                    "nas01".to_owned(),
                    1,
                    b"rot-1".to_vec()
                ),
                ("hub".to_owned(), "webhook".to_owned(), 2, Vec::new()),
            ],
            1_700_000_020,
        )
        .await,
        Err(PgSecretsError::InvalidInput(_))
    ));
    // Version mismatch rolls back the transaction so the first secret stays unchanged.
    assert!(matches!(
        repo.replace_all_ciphertexts(
            &[
                (
                    "connectors".to_owned(),
                    "nas01".to_owned(),
                    1,
                    b"rot-1".to_vec()
                ),
                ("hub".to_owned(), "webhook".to_owned(), 1, b"rot-2".to_vec()),
            ],
            1_700_000_020,
        )
        .await,
        Err(PgSecretsError::SecretVersionConflict { .. })
    ));
    // Partial rotation batch must be rejected to avoid leaving secrets on an old master key.
    assert!(matches!(
        repo.replace_all_ciphertexts(
            &[(
                "connectors".to_owned(),
                "nas01".to_owned(),
                1,
                b"rot-1".to_vec()
            )],
            1_700_000_020,
        )
        .await,
        Err(PgSecretsError::RotationSetMismatch {
            expected: 2,
            provided: 1
        })
    ));
    // Unknown key rolls back cleanly.
    assert!(matches!(
        repo.replace_all_ciphertexts(
            &[
                (
                    "connectors".to_owned(),
                    "nas01".to_owned(),
                    1,
                    b"rot-1".to_vec()
                ),
                ("hub".to_owned(), "unknown".to_owned(), 1, b"rot-2".to_vec()),
            ],
            1_700_000_020,
        )
        .await,
        Err(PgSecretsError::NotFound(_))
    ));

    let unchanged = repo
        .get_secret("connectors", "nas01")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.ciphertext, b"ct-nas-v1");
    assert_eq!(unchanged.updated_unix, 1_700_000_005);

    let rotated = repo
        .replace_all_ciphertexts(
            &[
                (
                    "connectors".to_owned(),
                    "nas01".to_owned(),
                    1,
                    b"rot-nas-v1".to_vec(),
                ),
                (
                    "hub".to_owned(),
                    "webhook".to_owned(),
                    2,
                    b"rot-webhook-v2".to_vec(),
                ),
            ],
            1_700_000_030,
        )
        .await
        .expect("atomic key rotation");
    assert_eq!(rotated, 2);

    let nas_after = repo
        .get_secret("connectors", "nas01")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(nas_after.ciphertext, b"rot-nas-v1");
    assert_eq!(nas_after.created_unix, 1_700_000_005);
    assert_eq!(nas_after.updated_unix, 1_700_000_030);
    assert_eq!(nas_after.version, 1);

    let wh_after = repo.get_secret("hub", "webhook").await.unwrap().unwrap();
    assert_eq!(wh_after.ciphertext, b"rot-webhook-v2");
    assert_eq!(wh_after.created_unix, 1_700_000_001);
    assert_eq!(wh_after.updated_unix, 1_700_000_030);
    assert_eq!(wh_after.version, 2);

    assert!(
        repo.delete_secret("hub", "webhook")
            .await
            .expect("delete existing")
    );
    assert!(
        !repo
            .delete_secret("hub", "webhook")
            .await
            .expect("delete absent")
    );
}

async fn verify_enrollment_and_certs(repo: &PgSecretsRepo) {
    let bad_window = sample_token("tok-bad", "hash-bad", 200, 100);
    assert!(matches!(
        repo.insert_enrollment_token(&bad_window).await,
        Err(PgSecretsError::InvalidInput(_))
    ));
    let mut unpaired = sample_token("tok-unpaired", "hash-unpaired", 100, 200);
    unpaired.used_unix = Some(150);
    assert!(matches!(
        repo.insert_enrollment_token(&unpaired).await,
        Err(PgSecretsError::InvalidInput(_))
    ));

    let tok_valid = sample_token("tok-01", "hash-01", 1_700_000_000, 1_700_000_600);
    let tok_second = sample_token("tok-02", "hash-02", 1_700_000_000, 1_700_000_600);
    let tok_revoked = sample_token("tok-03", "hash-03", 1_700_000_000, 1_700_000_600);
    let tok_expired = sample_token("tok-04", "hash-04", 1_700_000_000, 1_700_000_100);
    for tok in [&tok_valid, &tok_second, &tok_revoked, &tok_expired] {
        repo.insert_enrollment_token(tok)
            .await
            .expect("insert enrollment token");
    }

    assert!(matches!(
        repo.revoke_enrollment_token("tok-missing").await,
        Err(PgSecretsError::NotFound(_))
    ));
    let revoked_tok = repo
        .revoke_enrollment_token("tok-03")
        .await
        .expect("revoke token");
    assert!(revoked_tok.revoked);

    assert!(matches!(
        repo.redeem_enrollment_token_and_upsert_cert(
            "hash-missing",
            "node-01",
            FP_NODE_01,
            "CN=node-01",
            1_700_000_000,
            1_700_086_400,
            1_700_000_100,
        )
        .await,
        Err(PgSecretsError::NotFound(_))
    ));
    assert!(matches!(
        repo.redeem_enrollment_token_and_upsert_cert(
            "hash-03",
            "node-01",
            FP_NODE_01,
            "CN=node-01",
            1_700_000_000,
            1_700_086_400,
            1_700_000_100,
        )
        .await,
        Err(PgSecretsError::TokenRevoked)
    ));
    assert!(matches!(
        repo.redeem_enrollment_token_and_upsert_cert(
            "hash-04",
            "node-01",
            FP_NODE_01,
            "CN=node-01",
            1_700_000_000,
            1_700_086_400,
            1_700_000_100,
        )
        .await,
        Err(PgSecretsError::TokenExpired)
    ));
    assert!(matches!(
        repo.redeem_enrollment_token_and_upsert_cert(
            "hash-01",
            "node-01",
            FP_NODE_01,
            "CN=node-01",
            1_700_000_200,
            1_700_000_100,
            1_700_000_100,
        )
        .await,
        Err(PgSecretsError::InvalidInput(_))
    ));

    let cert1 = repo
        .redeem_enrollment_token_and_upsert_cert(
            "hash-01",
            "node-01",
            FP_NODE_01,
            "CN=node-01",
            1_700_000_000,
            1_700_086_400,
            1_700_000_100,
        )
        .await
        .expect("redeem valid token");
    assert_eq!(cert1.asset_id, "node-01");
    assert_eq!(cert1.fingerprint_sha256, FP_NODE_01);
    assert!(!cert1.revoked);
    assert_eq!(cert1.revoked_unix, None);

    // Replay of the redeemed token must fail.
    assert!(matches!(
        repo.redeem_enrollment_token_and_upsert_cert(
            "hash-01",
            "node-02",
            FP_NODE_02,
            "CN=node-02",
            1_700_000_000,
            1_700_086_400,
            1_700_000_105,
        )
        .await,
        Err(PgSecretsError::TokenAlreadyUsed)
    ));

    // Duplicate fingerprint on a second asset must roll back token consumption.
    assert!(matches!(
        repo.redeem_enrollment_token_and_upsert_cert(
            "hash-02",
            "node-02",
            FP_NODE_01,
            "CN=node-02",
            1_700_000_000,
            1_700_086_400,
            1_700_000_110,
        )
        .await,
        Err(PgSecretsError::DuplicateFingerprint)
    ));
    let tokens = repo.list_enrollment_tokens().await.expect("list tokens");
    assert_eq!(tokens.len(), 4);
    assert_eq!(tokens[0].used_unix, Some(1_700_000_100));
    assert_eq!(tokens[0].used_by_asset_id.as_deref(), Some("node-01"));
    assert_eq!(tokens[1].used_unix, None);
    assert_eq!(tokens[1].used_by_asset_id, None);

    // Revoking node-01 preserves the initial timestamp on repeated calls.
    assert!(matches!(
        repo.revoke_agent_cert("missing-node", 1_700_000_200).await,
        Err(PgSecretsError::NotFound(_))
    ));
    let revoked_cert = repo
        .revoke_agent_cert("node-01", 1_700_000_200)
        .await
        .expect("revoke cert");
    assert!(revoked_cert.revoked);
    assert_eq!(revoked_cert.revoked_unix, Some(1_700_000_200));
    let revoked_again = repo
        .revoke_agent_cert("node-01", 1_700_000_300)
        .await
        .expect("revoke cert again");
    assert_eq!(revoked_again.revoked_unix, Some(1_700_000_200));

    // Re-enrolling node-01 with the unburned token replaces the cert and clears revocation.
    let replaced = repo
        .redeem_enrollment_token_and_upsert_cert(
            "hash-02",
            "node-01",
            FP_NODE_01_NEW,
            "CN=node-01",
            1_700_000_400,
            1_700_172_800,
            1_700_000_400,
        )
        .await
        .expect("re-enroll node-01");
    assert_eq!(replaced.fingerprint_sha256, FP_NODE_01_NEW);
    assert!(!replaced.revoked);
    assert_eq!(replaced.revoked_unix, None);

    let fetched_cert = repo
        .get_agent_cert("node-01")
        .await
        .expect("get cert")
        .expect("cert exists");
    assert_eq!(fetched_cert, replaced);
    assert!(
        repo.get_agent_cert("node-99")
            .await
            .expect("get missing cert")
            .is_none()
    );
    assert_eq!(
        repo.list_agent_certs().await.expect("list certs"),
        vec![replaced]
    );
}

fn sample_token(
    id: &str,
    token_hash: &str,
    created_unix: i64,
    expires_unix: i64,
) -> PgEnrollmentTokenRow {
    PgEnrollmentTokenRow {
        id: id.to_owned(),
        token_hash: token_hash.to_owned(),
        label: "nas01".to_owned(),
        created_by: "admin".to_owned(),
        created_unix,
        expires_unix,
        used_unix: None,
        used_by_asset_id: None,
        revoked: false,
    }
}

async fn truncate_secret_tables(pool: &sqlx::PgPool) {
    sqlx::query::<Postgres>(
        "TRUNCATE TABLE encrypted_secrets, enrollment_tokens, agent_certificates \
         RESTART IDENTITY CASCADE",
    )
    .execute(pool)
    .await
    .expect("truncate secret tables");
}
