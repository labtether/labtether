//! SQLite integration tests for core Hub persistence, auth, sign-in, secrets,
//! notifications, live activities, file locks, CLI migrate/backup/restore, and
//! portable v2 snapshots. Runs unconditionally without external Postgres.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use sqlx::types::Json;

use labtether_hub_db::cli_migrate::{DbCliCommand, run_db_cli_command};
use labtether_hub_db::pg_auth::{PgApiKeyRow, PgAuthRepo, PgSessionRow, PgUserRow};
use labtether_hub_db::pg_connections::PgConnectionRow;
use labtether_hub_db::pg_device_credentials::PgDeviceCredentialRow;
use labtether_hub_db::pg_docker_hosts::PgDockerHostRow;
use labtether_hub_db::pg_live_activities::{PgLiveActivitiesRepo, PgLiveActivityRow};
use labtether_hub_db::pg_notifications::{
    PgChannelRow, PgNotificationRow, PgNotificationsRepo, PgPhoneRow, SealedSecret,
};
use labtether_hub_db::pg_secrets::{PgEnrollmentTokenRow, PgSecretsRepo};
use labtether_hub_db::pg_sign_in::{
    PgSsoIdentityRow, PgSsoSettings, PgTwoFactorRow, RecoveryCode, SecretChange,
};
use labtether_hub_db::{
    DbHold, DbPool, InstanceLock, PersistentStore, SqliteStore, StoredAlert, StoredAsset,
};

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "labtether-hub-db-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn sqlite_auth_signin_notifications_and_live_activities_round_trip() {
    let store = SqliteStore::in_memory().await.expect("sqlite in-memory");
    let pool: DbPool = store.pool().clone().into();
    let now = 1_770_000_000;

    let auth = PgAuthRepo::new(pool.clone());
    let user = PgUserRow {
        id: "usr-01".to_owned(),
        username: "admin".to_owned(),
        display_name: "Admin".to_owned(),
        role: "admin".to_owned(),
        password_hash: "argon2id$hash".to_owned(),
        disabled: false,
        created_unix: now,
        updated_unix: now,
    };
    auth.insert_user(&user).await.expect("insert user");
    assert_eq!(
        auth.get_user_by_username("admin").await.expect("get user"),
        Some(user.clone())
    );
    assert!(
        auth.set_user_disabled("usr-01", true, now + 5)
            .await
            .expect("disable user")
            .disabled
    );
    assert!(
        !auth
            .set_user_disabled("usr-01", false, now + 6)
            .await
            .expect("re-enable user")
            .disabled
    );

    let keep_sess = PgSessionRow {
        token_hash: "a".repeat(64),
        user_id: "usr-01".to_owned(),
        created_unix: now,
        expires_unix: now + 3600,
        revoked: false,
    };
    let drop_sess = PgSessionRow {
        token_hash: "b".repeat(64),
        ..keep_sess.clone()
    };
    auth.insert_session(&keep_sess).await.expect("insert s1");
    auth.insert_session(&drop_sess).await.expect("insert s2");
    auth.revoke_user_sessions("usr-01", Some(&keep_sess.token_hash))
        .await
        .expect("revoke other sessions");
    assert_eq!(
        auth.list_active_sessions(now).await.expect("active").len(),
        1
    );

    let key = PgApiKeyRow {
        id: "key-01".to_owned(),
        user_id: "usr-01".to_owned(),
        name: "HA Key".to_owned(),
        role: Some("operator".to_owned()),
        key_prefix: "lt_live_abc".to_owned(),
        key_hash: "c".repeat(64),
        scopes: vec!["events:read".to_owned(), "alerts:write".to_owned()],
        created_unix: now,
        last_used_unix: None,
        expires_unix: None,
        revoked: false,
    };
    auth.insert_api_key(&key).await.expect("insert api key");
    assert!(
        auth.touch_api_key_last_used("key-01", now + 20)
            .await
            .expect("touch key")
    );
    let loaded_key = auth
        .get_api_key_by_hash(&key.key_hash)
        .await
        .expect("get key")
        .expect("present");
    assert_eq!(loaded_key.last_used_unix, Some(now + 20));
    assert_eq!(loaded_key.scopes, key.scopes);

    // 2FA & SSO sign-in tables
    let two_fa = PgTwoFactorRow {
        user_id: "usr-01".to_owned(),
        sealed_key: Some(vec![1, 2, 3, 4]),
        enabled_unix: now,
        last_step: 42,
        recovery_codes: Json(vec![RecoveryCode {
            hash: "d".repeat(64),
            used_unix: None,
        }]),
    };
    auth.insert_two_factor(&two_fa).await.expect("insert 2fa");
    assert_eq!(auth.list_two_factor().await.expect("list 2fa").len(), 1);
    let sso_settings = PgSsoSettings {
        enabled: true,
        display_name: "Lab SSO".to_owned(),
        issuer: "https://sso.example.com".to_owned(),
        client_id: "labtether".to_owned(),
        scopes: Json(vec!["openid".to_owned(), "email".to_owned()]),
        role_claim: "groups".to_owned(),
        admin_values: Json(vec!["admins".to_owned()]),
        operator_values: Json(vec!["ops".to_owned()]),
        default_role: "viewer".to_owned(),
        create_accounts: true,
        ca_cert_pem: None,
        updated_unix: now,
    };
    auth.save_sso_settings(&sso_settings, SecretChange::Set(&[9, 8, 7]))
        .await
        .expect("save sso");
    assert_eq!(
        auth.get_sso_secret().await.expect("sso secret"),
        Some(vec![9, 8, 7])
    );
    auth.insert_sso_user(
        &PgUserRow {
            id: "usr-02".to_owned(),
            username: "sso-user".to_owned(),
            ..user
        },
        &PgSsoIdentityRow {
            issuer: sso_settings.issuer.clone(),
            subject: "sub-1".to_owned(),
            user_id: "usr-02".to_owned(),
            created_unix: now,
        },
    )
    .await
    .expect("insert sso user");
    assert_eq!(auth.list_sso_identities().await.expect("list sso").len(), 1);

    // Notifications & phones
    let notif = PgNotificationsRepo::new(pool.clone());
    let channel = PgChannelRow {
        id: "ch-01".to_owned(),
        name: "Ops Chat".to_owned(),
        kind: "ntfy".to_owned(),
        settings: Json(json!({"topic": "lab"})),
        enabled: true,
        level: "all".to_owned(),
        device_ids: Json(vec!["node-01".to_owned()]),
        group_ids: Json(vec![]),
        progress: Json(json!({})),
        created_by: "usr-01".to_owned(),
        created_unix: now,
        updated_unix: now,
    };
    notif
        .save_channel(&channel, SealedSecret::Set(&[5, 6]))
        .await
        .expect("save channel");
    notif
        .save_progress(
            "ch-01",
            &json!({"sent": 1}),
            &[PgNotificationRow {
                id: "nd-01".to_owned(),
                channel_id: "ch-01".to_owned(),
                message: "CPU high".to_owned(),
                status: "sent".to_owned(),
                error: String::new(),
                attempts: 1,
                is_test: false,
                created_unix: now,
                updated_unix: now,
                next_try_unix: None,
            }],
            &[],
        )
        .await
        .expect("save progress");
    notif
        .save_phone(
            &PgPhoneRow {
                device_id: "ios-01".to_owned(),
                user_id: "usr-01".to_owned(),
                environment: "production".to_owned(),
                time_zone: "UTC".to_owned(),
                preferences: Json(json!({"quiet": false})),
                created_unix: now,
                updated_unix: now,
            },
            &[0xAA, 0xBB],
        )
        .await
        .expect("save phone");
    assert_eq!(notif.list_channels().await.expect("channels").len(), 1);
    assert_eq!(
        notif.list_deliveries(10).await.expect("deliveries").len(),
        1
    );
    assert_eq!(notif.list_phones().await.expect("phones").len(), 1);

    // Live activities
    let la = PgLiveActivitiesRepo::new(pool);
    la.upsert(&PgLiveActivityRow {
        incident_id: "inc-01".to_owned(),
        activity_id: "act-01".to_owned(),
        registration_id: "reg-01".to_owned(),
        device_id: "ios-01".to_owned(),
        push_transport: "relay".to_owned(),
        relay_registration_id: Some("relay-reg-01".to_owned()),
        owner_user_id: "usr-01".to_owned(),
        updated_at: now,
        expires_at: now + 3600,
    })
    .await
    .expect("upsert live activity");
    assert_eq!(la.list_unexpired(now).await.expect("active la").len(), 1);
    assert_eq!(la.prune_expired(now + 4000).await.expect("prune la"), 1);
}

#[tokio::test]
async fn sqlite_secrets_connections_credentials_docker_and_cli_backup_round_trip() {
    let dir = TempDir::new("core");
    let db_path = dir.0.join("hub.db");
    let db_url = format!("sqlite://{}", db_path.display());
    let backup_path = dir.0.join("snapshot.json");
    let now = 1_770_000_100;

    let store = PersistentStore::connect_and_migrate(&db_url)
        .await
        .expect("connect");
    let lock = InstanceLock::try_acquire(&db_url)
        .await
        .expect("acquire lock");
    assert!(InstanceLock::try_acquire(&db_url).await.is_err());

    let hub_store = store.hub_store();
    let asset = StoredAsset {
        asset_id: "node-01".to_owned(),
        name: "nas01".to_owned(),
        status: "online".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["shell".to_owned(), "metrics".to_owned()],
        last_seen_unix: now,
        device_type: Some("server".to_owned()),
        source: Some("agent".to_owned()),
        mac_address: None,
    };
    hub_store.upsert_asset(asset).await.expect("upsert asset");
    hub_store
        .upsert_alert(StoredAlert {
            asset_id: "node-01".to_owned(),
            asset_name: "nas01".to_owned(),
            summary: "Disk warm".to_owned(),
            active: true,
            acknowledged: false,
            updated_unix: now,
            started_unix: Some(now - 60),
            acknowledged_unix: None,
            resolved_unix: None,
        })
        .await
        .expect("upsert alert");

    let secrets = PgSecretsRepo::new(store.db_pool());
    let s1 = secrets
        .upsert_secret("global", "api_token", 1, &[10, 20, 30], now)
        .await
        .expect("upsert secret");
    assert_eq!(s1.version, 1);
    secrets
        .replace_all_ciphertexts(
            &[("global".to_owned(), "api_token".to_owned(), 1, vec![40, 50])],
            now + 1,
        )
        .await
        .expect("rotate ciphertext");
    assert_eq!(
        secrets
            .get_secret("global", "api_token")
            .await
            .expect("get rotated")
            .expect("present")
            .ciphertext,
        vec![40, 50]
    );

    let tok_hash = "e".repeat(64);
    let cert_fp = "f".repeat(64);
    secrets
        .insert_enrollment_token(&PgEnrollmentTokenRow {
            id: "tok-01".to_owned(),
            token_hash: tok_hash.clone(),
            label: "node-01".to_owned(),
            created_by: "admin".to_owned(),
            created_unix: now,
            expires_unix: now + 600,
            used_unix: None,
            used_by_asset_id: None,
            revoked: false,
            asset_id: Some("node-01".to_owned()),
        })
        .await
        .expect("insert enroll token");
    let cert = secrets
        .redeem_enrollment_token_and_upsert_cert(
            &tok_hash,
            "node-01",
            &cert_fp,
            "CN=node-01",
            now,
            now + 86_400,
            now + 5,
        )
        .await
        .expect("redeem token");
    assert_eq!(cert.asset_id, "node-01");

    let tok2_hash = "2".repeat(64);
    secrets
        .insert_enrollment_token(&PgEnrollmentTokenRow {
            id: "tok-02".to_owned(),
            token_hash: tok2_hash,
            label: "node-01-cred".to_owned(),
            created_by: "admin".to_owned(),
            created_unix: now,
            expires_unix: now + 600,
            used_unix: None,
            used_by_asset_id: None,
            revoked: false,
            asset_id: Some("node-01".to_owned()),
        })
        .await
        .expect("insert enroll token 2");
    assert!(
        secrets
            .insert_device_credential(&PgDeviceCredentialRow {
                id: "cred-01".to_owned(),
                credential_hash: "1".repeat(64),
                asset_id: "node-01".to_owned(),
                token_id: "tok-02".to_owned(),
                created_unix: now,
                first_used_unix: None,
                revoked: false,
                revoked_unix: None,
            })
            .await
            .expect("insert device cred")
    );
    assert!(
        secrets
            .confirm_device_credential("cred-01", now + 10)
            .await
            .expect("confirm cred")
    );
    secrets
        .insert_connection(
            &PgConnectionRow {
                id: "conn-01".to_owned(),
                kind: "proxmox".to_owned(),
                name: "PVE".to_owned(),
                address: "https://192.0.2.10:8006".to_owned(),
                token_id: "root@pam!demo".to_owned(),
                ca_cert_pem: None,
                fingerprint: None,
                created_by: "admin".to_owned(),
                created_unix: now,
            },
            &[7, 7, 7],
        )
        .await
        .expect("insert connection");
    secrets
        .insert_docker_host(
            &PgDockerHostRow {
                id: "dh-01".to_owned(),
                name: "docker01".to_owned(),
                address: "https://192.0.2.11:2376".to_owned(),
                ca_cert_pem: None,
                client_cert_pem: None,
                created_by: "admin".to_owned(),
                created_unix: now,
            },
            Some(&[8, 8, 8]),
        )
        .await
        .expect("insert docker host");

    // Verify DbHold reconnect + CLI backup/restore round-trip into a second SQLite DB
    let hold = DbHold::take(&store.db_pool()).await.expect("take hold");
    let reconnected = hold.connect().await.expect("reconnect via hold");
    assert_eq!(
        reconnected
            .hub_store()
            .list_assets()
            .await
            .expect("assets")
            .len(),
        1
    );
    hold.close().await;
    lock.release().await;

    run_db_cli_command(
        &db_url,
        DbCliCommand::Backup {
            output_path: backup_path.clone(),
        },
    )
    .await
    .expect("cli backup");

    let restored_url = format!("sqlite://{}", dir.0.join("restored.db").display());
    run_db_cli_command(&restored_url, DbCliCommand::Migrate)
        .await
        .expect("cli migrate");
    run_db_cli_command(
        &restored_url,
        DbCliCommand::Restore {
            input_path: backup_path,
        },
    )
    .await
    .expect("cli restore");

    let restored = PersistentStore::connect_and_migrate(&restored_url)
        .await
        .expect("open restored");
    let r_secrets = PgSecretsRepo::new(restored.db_pool());
    assert_eq!(
        restored
            .hub_store()
            .list_assets()
            .await
            .expect("r assets")
            .len(),
        1
    );
    assert_eq!(
        r_secrets.list_connections().await.expect("r conns").len(),
        1
    );
    assert_eq!(r_secrets.list_docker_hosts().await.expect("r dh").len(), 1);
    assert_eq!(
        r_secrets
            .get_secret("global", "api_token")
            .await
            .expect("r secret")
            .expect("present")
            .ciphertext,
        vec![40, 50]
    );
}
