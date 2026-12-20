//! Live PostgreSQL round-trip test for `pg_auth` (`0002_auth_users_apikeys.sql`).

use labtether_hub_db::pg_auth::{PgApiKeyRow, PgAuthRepo, PgSessionRow, PgUserRow};
use labtether_hub_db::{PostgresStore, StoreError};
use sqlx::Postgres;

/// Risk: schema column mismatches, JSONB scope encoding, session pruning boundaries, or
/// non-atomic account disabling could break authentication against a real PostgreSQL instance.
#[tokio::test]
async fn postgres_auth_users_sessions_api_keys_round_trip() {
    let database_url = std::env::var("LABTETHER_TEST_DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let Some(database_url) = database_url else {
        eprintln!("skipping pg_auth_roundtrip: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let store = PostgresStore::connect_and_migrate(&database_url)
        .await
        .expect("connect and run migrations");
    let repo = PgAuthRepo::new(store.pool().clone());

    truncate_auth(repo.pool()).await;

    let ops = PgUserRow {
        id: "usr-01".to_owned(),
        username: "ops01".to_owned(),
        display_name: "Operations Account".to_owned(),
        role: "operator".to_owned(),
        password_hash: "test-password-digest-01".to_owned(),
        disabled: false,
        created_unix: 1_700_000_000,
        updated_unix: 1_700_000_000,
    };
    let viewer = PgUserRow {
        id: "usr-02".to_owned(),
        username: "viewer01".to_owned(),
        display_name: "Viewer Account".to_owned(),
        role: "viewer".to_owned(),
        password_hash: "test-password-digest-02".to_owned(),
        disabled: false,
        created_unix: 1_700_000_001,
        updated_unix: 1_700_000_001,
    };

    repo.insert_user(&viewer).await.expect("insert viewer");
    repo.insert_user(&ops).await.expect("insert ops");
    assert!(repo.insert_user(&ops).await.is_err());

    assert_eq!(
        repo.get_user_by_username("ops01")
            .await
            .expect("get by username"),
        Some(ops.clone())
    );
    assert_eq!(
        repo.get_user_by_id("usr-02").await.expect("get by id"),
        Some(viewer.clone())
    );
    assert_eq!(
        repo.get_user_by_id("missing-user")
            .await
            .expect("get missing"),
        None
    );
    assert_eq!(
        repo.list_users().await.expect("list users"),
        vec![ops.clone(), viewer.clone()]
    );

    let expired = PgSessionRow {
        token_hash: "test-session-digest-expired".to_owned(),
        user_id: "usr-01".to_owned(),
        created_unix: 1_700_000_000,
        expires_unix: 1_700_000_100,
        revoked: false,
    };
    let active_ops_a = PgSessionRow {
        token_hash: "test-session-digest-ops-a".to_owned(),
        user_id: "usr-01".to_owned(),
        created_unix: 1_700_000_010,
        expires_unix: 1_700_003_600,
        revoked: false,
    };
    let active_ops_b = PgSessionRow {
        token_hash: "test-session-digest-ops-b".to_owned(),
        user_id: "usr-01".to_owned(),
        created_unix: 1_700_000_020,
        expires_unix: 1_700_003_600,
        revoked: false,
    };
    let active_viewer = PgSessionRow {
        token_hash: "test-session-digest-viewer".to_owned(),
        user_id: "usr-02".to_owned(),
        created_unix: 1_700_000_030,
        expires_unix: 1_700_003_600,
        revoked: false,
    };

    for session in [&expired, &active_ops_a, &active_ops_b, &active_viewer] {
        repo.insert_session(session).await.expect("insert session");
    }
    assert_eq!(
        repo.get_session_by_hash(&active_ops_a.token_hash)
            .await
            .expect("get session"),
        Some(active_ops_a.clone())
    );

    assert!(
        repo.revoke_session(&active_ops_a.token_hash)
            .await
            .expect("revoke session")
    );
    assert!(
        !repo
            .revoke_session(&active_ops_a.token_hash)
            .await
            .expect("revoke already revoked")
    );
    assert!(
        repo.get_session_by_hash(&active_ops_a.token_hash)
            .await
            .expect("reload revoked session")
            .unwrap()
            .revoked
    );

    // Prune boundary includes `expires_unix == now_unix` while preserving unexpired rows.
    let pruned = repo
        .prune_expired_sessions(1_700_000_100)
        .await
        .expect("prune expired sessions");
    assert_eq!(pruned, 1);
    assert_eq!(
        repo.get_session_by_hash(&expired.token_hash)
            .await
            .expect("lookup pruned"),
        None
    );
    assert!(
        repo.get_session_by_hash(&active_ops_a.token_hash)
            .await
            .expect("lookup unexpired revoked")
            .is_some()
    );

    let key_a = PgApiKeyRow {
        id: "key-01".to_owned(),
        user_id: "usr-01".to_owned(),
        name: "inventory-sync".to_owned(),
        key_prefix: "demo1".to_owned(),
        key_hash: "test-api-key-digest-01".to_owned(),
        scopes: vec!["assets:read".to_owned(), "alerts:read".to_owned()],
        created_unix: 1_700_000_050,
        last_used_unix: None,
        expires_unix: Some(1_700_086_400),
        revoked: false,
    };
    let key_b = PgApiKeyRow {
        id: "key-02".to_owned(),
        user_id: "usr-01".to_owned(),
        name: "backup-check".to_owned(),
        key_prefix: "demo2".to_owned(),
        key_hash: "test-api-key-digest-02".to_owned(),
        scopes: vec![],
        created_unix: 1_700_000_060,
        last_used_unix: None,
        expires_unix: None,
        revoked: false,
    };

    repo.insert_api_key(&key_b).await.expect("insert key_b");
    repo.insert_api_key(&key_a).await.expect("insert key_a");

    assert_eq!(
        repo.get_api_key_by_hash(&key_a.key_hash)
            .await
            .expect("get key_a"),
        Some(key_a.clone())
    );
    assert_eq!(
        repo.list_api_keys_for_user("usr-01")
            .await
            .expect("list api keys"),
        vec![key_a.clone(), key_b.clone()]
    );

    assert!(
        repo.touch_api_key_last_used(&key_a.id, 1_700_000_200)
            .await
            .expect("touch key_a")
    );
    assert!(
        repo.touch_api_key_last_used(&key_a.id, 1_700_000_150)
            .await
            .expect("touch key_a with older timestamp")
    );
    assert_eq!(
        repo.get_api_key_by_hash(&key_a.key_hash)
            .await
            .expect("reload key_a")
            .unwrap()
            .last_used_unix,
        Some(1_700_000_200)
    );

    assert!(repo.revoke_api_key(&key_a.id).await.expect("revoke key_a"));
    assert!(
        !repo
            .revoke_api_key(&key_a.id)
            .await
            .expect("revoke already revoked key_a")
    );
    assert!(
        !repo
            .touch_api_key_last_used(&key_a.id, 1_700_000_300)
            .await
            .expect("touch revoked key_a")
    );
    let reloaded_key_a = repo
        .get_api_key_by_hash(&key_a.key_hash)
        .await
        .expect("reload revoked key_a")
        .unwrap();
    assert!(reloaded_key_a.revoked);
    assert_eq!(reloaded_key_a.last_used_unix, Some(1_700_000_200));

    assert!(matches!(
        repo.set_user_disabled("missing-user", true, 1_700_000_400)
            .await,
        Err(StoreError::NotFound(_))
    ));

    let disabled_ops = repo
        .set_user_disabled("usr-01", true, 1_700_000_400)
        .await
        .expect("disable ops user");
    assert!(disabled_ops.disabled);
    assert_eq!(disabled_ops.updated_unix, 1_700_000_400);
    assert!(
        repo.get_session_by_hash(&active_ops_b.token_hash)
            .await
            .expect("reload ops_b session")
            .unwrap()
            .revoked
    );
    assert!(
        !repo
            .get_session_by_hash(&active_viewer.token_hash)
            .await
            .expect("reload viewer session")
            .unwrap()
            .revoked
    );

    let reenabled_ops = repo
        .set_user_disabled("usr-01", false, 1_700_000_500)
        .await
        .expect("reenable ops user");
    assert!(!reenabled_ops.disabled);
    assert!(
        repo.get_session_by_hash(&active_ops_b.token_hash)
            .await
            .expect("ops_b remains revoked after reenable")
            .unwrap()
            .revoked
    );

    truncate_auth(repo.pool()).await;
}

async fn truncate_auth(pool: &sqlx::PgPool) {
    sqlx::query::<Postgres>("TRUNCATE TABLE api_keys, sessions, users")
        .execute(pool)
        .await
        .expect("truncate auth tables");
}
