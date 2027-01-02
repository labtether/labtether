//! Live PostgreSQL migration, CRUD, and backup/restore round-trip integration test.

use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_db::{
    HubSnapshot, HubStore, InstanceLockError, PgHold, PgInstanceLock, PostgresStore, StoreError,
    StoredAlert, StoredAsset,
};
use sqlx::Postgres;

/// Risk: SQLx migrations, parameterized Postgres queries, or JSON backup/restore could fail
/// against a real PostgreSQL instance despite passing in-memory tests.
#[tokio::test]
async fn postgres_migrations_alerts_and_backup_restore_round_trip() {
    let Some(db) = TestPgDb::from_env("core")
        .await
        .expect("create isolated test db")
    else {
        eprintln!("skipping core_roundtrip: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let store = db.store();

    // Re-running migrations on an already-migrated schema must be a clean no-op.
    PostgresStore::migrate(store.pool())
        .await
        .expect("migrations must be idempotent");

    let nas_initial = StoredAsset {
        asset_id: "node-01".to_owned(),
        name: "nas01".to_owned(),
        status: "online".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned()],
        last_seen_unix: 1_700_000_001,
        mac_address: Some("02:00:5e:00:53:01".to_owned()),
        ..StoredAsset::default()
    };
    store
        .upsert_asset(nas_initial)
        .await
        .expect("insert initial nas01");

    let nas_updated = StoredAsset {
        asset_id: "node-01".to_owned(),
        name: "nas01".to_owned(),
        status: "degraded".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        last_seen_unix: 1_700_000_010,
        ..StoredAsset::default()
    };
    let pve = StoredAsset {
        asset_id: "node-02".to_owned(),
        name: "pve01".to_owned(),
        status: "online".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["docker".to_owned()],
        last_seen_unix: 1_700_000_012,
        ..StoredAsset::default()
    };
    store
        .upsert_asset(nas_updated.clone())
        .await
        .expect("update nas01");
    store.upsert_asset(pve.clone()).await.expect("insert pve01");

    // A write without a MAC address keeps the known one, which is needed to wake the device.
    let nas_updated = StoredAsset {
        mac_address: Some("02:00:5e:00:53:01".to_owned()),
        ..nas_updated
    };
    let assets = store.list_assets().await.expect("list assets");
    assert_eq!(assets, vec![nas_updated.clone(), pve.clone()]);

    store
        .upsert_alert(StoredAlert {
            asset_id: "node-01".to_owned(),
            asset_name: "nas01".to_owned(),
            summary: "nas01 reported status degraded".to_owned(),
            active: true,
            acknowledged: false,
            updated_unix: 1_700_000_020,
            ..StoredAlert::default()
        })
        .await
        .expect("insert alert");

    let alerts = store.list_alerts().await.expect("list alerts");
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].asset_id, "node-01");
    assert_eq!(alerts[0].asset_name, "nas01");
    assert!(alerts[0].active);
    assert!(!alerts[0].acknowledged);

    assert!(matches!(
        store.acknowledge_alert("missing-node").await,
        Err(StoreError::NotFound(_))
    ));

    let acked = store
        .acknowledge_alert("node-01")
        .await
        .expect("acknowledge alert");
    assert!(acked.active);
    assert!(acked.acknowledged);
    assert_eq!(acked.asset_name, "nas01");

    let audit_count = sqlx::query_scalar::<Postgres, i64>(
        "SELECT COUNT(*) FROM audit_events WHERE event_type = $1 AND subject = $2",
    )
    .bind("alert.acknowledged")
    .bind("node-01")
    .fetch_one(store.pool())
    .await
    .expect("count audit events");
    assert_eq!(audit_count, 1);

    let snapshot = store.export_snapshot().await.expect("export snapshot");
    let raw_json = snapshot.to_json_vec().expect("serialize snapshot");

    truncate_all(store.pool()).await;
    assert!(store.list_assets().await.unwrap().is_empty());
    assert!(store.list_alerts().await.unwrap().is_empty());

    let decoded = HubSnapshot::from_json_slice(&raw_json).expect("decode snapshot");
    store
        .restore_snapshot(decoded)
        .await
        .expect("restore snapshot");

    assert_eq!(store.list_assets().await.unwrap(), snapshot.assets);
    assert_eq!(store.list_alerts().await.unwrap(), snapshot.alerts);

    db.cleanup().await;
}

async fn truncate_all(pool: &sqlx::PgPool) {
    sqlx::query::<Postgres>(
        "TRUNCATE TABLE alert_incidents, assets, audit_events RESTART IDENTITY CASCADE",
    )
    .execute(pool)
    .await
    .expect("truncate hub tables");
}

/// Risk: two Hub processes start against the same PostgreSQL database, or the single-instance
/// advisory lock occupies a pooled connection and deadlocks `PgHold::take` during backup restore.
#[tokio::test]
async fn postgres_instance_lock_blocks_second_hub_and_does_not_block_pg_hold() {
    let Some(db) = TestPgDb::from_env("instance_lock")
        .await
        .expect("create isolated test db")
    else {
        eprintln!("skipping instance_lock: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let first = PgInstanceLock::try_acquire(db.database_url())
        .await
        .expect("first hub acquires instance lock");

    let second = PgInstanceLock::try_acquire(db.database_url()).await;
    assert!(matches!(second, Err(InstanceLockError::Busy)));

    // Holding the instance lock must not block draining the query pool for backup restore.
    let hold = PgHold::take(db.pool())
        .await
        .expect("PgHold::take must not deadlock with PgInstanceLock");
    drop(hold);

    first.release().await;

    let third = PgInstanceLock::try_acquire(db.database_url())
        .await
        .expect("second hub acquires lock after release");
    drop(third);

    // Dropping the lock closes its connection, allowing another hub to acquire it.
    let fourth = PgInstanceLock::try_acquire(db.database_url())
        .await
        .expect("hub acquires lock after drop");
    fourth.release().await;

    db.cleanup().await;
}
