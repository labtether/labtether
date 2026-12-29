//! Live PostgreSQL round-trip test for automation persistence and `FOR UPDATE SKIP LOCKED` jobs.

use labtether_hub_db::pg_automation::{
    PgAutomationRepo, PgJobRow, PgSavedActionRow, PgScheduleRow, PgWebhookDeliveryRow, PgWebhookRow,
};
use labtether_hub_db::pg_test_db::TestPgDb;
use serde_json::json;
use sqlx::Postgres;

/// Risk: SQL mismatches, broken foreign keys, missed secret redaction, or flawed
/// `FOR UPDATE SKIP LOCKED` job transitions could break automation against PostgreSQL.
#[tokio::test]
async fn postgres_automation_round_trip() {
    let Some(db) = TestPgDb::from_env("automation")
        .await
        .expect("create isolated test db")
    else {
        eprintln!("skipping automation_roundtrip: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let pool = db.pool().clone();
    let repo = PgAutomationRepo::new(pool.clone());

    let now = 1_700_000_100_i64;
    verify_saved_actions_and_schedules(&repo, now).await;
    verify_webhooks_and_deliveries(&repo, &pool, now).await;
    verify_job_queue_skip_locked_lifecycle(&repo, &pool, now).await;

    db.cleanup().await;
}

async fn verify_saved_actions_and_schedules(repo: &PgAutomationRepo, now: i64) {
    let initial_action = PgSavedActionRow {
        id: "act-01".to_owned(),
        name: "Disk Check".to_owned(),
        description: "Check free space".to_owned(),
        steps: json!([{ "name": "df", "command": "df -h", "target": "nas01" }]),
        created_by: "admin-01".to_owned(),
        created_unix: now - 50,
        updated_unix: now - 50,
    };
    repo.upsert_saved_action(&initial_action)
        .await
        .expect("insert saved action");

    let updated_action = PgSavedActionRow {
        name: "Disk Space Check".to_owned(),
        created_unix: now,
        updated_unix: now,
        ..initial_action.clone()
    };
    repo.upsert_saved_action(&updated_action)
        .await
        .expect("update saved action");

    let actions = repo.list_saved_actions().await.expect("list saved actions");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].name, "Disk Space Check");
    assert_eq!(actions[0].created_unix, now - 50);
    assert_eq!(actions[0].updated_unix, now);

    let due_schedule = PgScheduleRow {
        id: "sch-due".to_owned(),
        name: "Hourly Disk Check".to_owned(),
        spec_kind: "interval".to_owned(),
        spec_value: "3600".to_owned(),
        action_id: Some("act-01".to_owned()),
        command: String::new(),
        targets: vec!["nas01".to_owned(), "pve01".to_owned()],
        group_id: Some("grp-core".to_owned()),
        enabled: true,
        created_by: "admin-01".to_owned(),
        owner_user_id: Some("usr-01".to_owned()),
        created_by_key_id: Some("key-01".to_owned()),
        created_unix: now - 60,
        updated_unix: now - 60,
        last_run_unix: None,
        next_run_unix: Some(now - 5),
        last_run_status: String::new(),
        last_error: String::new(),
        last_run_job_id: None,
    };
    let future_schedule = PgScheduleRow {
        id: "sch-future".to_owned(),
        action_id: None,
        next_run_unix: Some(now + 600),
        ..due_schedule.clone()
    };
    let disabled_schedule = PgScheduleRow {
        id: "sch-disabled".to_owned(),
        action_id: None,
        enabled: false,
        next_run_unix: Some(now - 10),
        ..due_schedule.clone()
    };
    let unscheduled = PgScheduleRow {
        id: "sch-unscheduled".to_owned(),
        action_id: None,
        next_run_unix: None,
        ..due_schedule.clone()
    };

    for row in [
        &due_schedule,
        &future_schedule,
        &disabled_schedule,
        &unscheduled,
    ] {
        repo.upsert_schedule(row).await.expect("upsert schedule");
    }

    let due = repo
        .list_due_schedules(now)
        .await
        .expect("list due schedules");
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, "sch-due");
    assert_eq!(due[0].targets, vec!["nas01", "pve01"]);
    assert_eq!(due[0].owner_user_id.as_deref(), Some("usr-01"));
    assert_eq!(due[0].created_by_key_id.as_deref(), Some("key-01"));

    assert!(
        !repo
            .advance_schedule_next_run("sch-missing", now + 3600, now)
            .await
            .expect("advance missing schedule")
    );
    assert!(
        repo.advance_schedule_next_run("sch-due", now + 3600, now)
            .await
            .expect("advance due schedule")
    );
    assert!(
        repo.list_due_schedules(now)
            .await
            .expect("re-list due schedules")
            .is_empty()
    );

    let advanced_action_id = sqlx::query_scalar::<Postgres, Option<String>>(
        "SELECT action_id FROM schedules WHERE id = $1",
    )
    .bind("sch-due")
    .fetch_one(repo.pool().as_postgres().expect("postgres pool"))
    .await
    .expect("read schedule action_id");
    assert_eq!(advanced_action_id.as_deref(), Some("act-01"));

    assert!(
        repo.delete_saved_action("act-01")
            .await
            .expect("delete saved action")
    );
    assert!(
        !repo
            .delete_saved_action("act-01")
            .await
            .expect("delete absent saved action")
    );
    assert!(
        repo.list_saved_actions()
            .await
            .expect("list actions after delete")
            .is_empty()
    );

    let cleared_action_id = sqlx::query_scalar::<Postgres, Option<String>>(
        "SELECT action_id FROM schedules WHERE id = $1",
    )
    .bind("sch-due")
    .fetch_one(repo.pool().as_postgres().expect("postgres pool"))
    .await
    .expect("read cleared action_id");
    assert_eq!(cleared_action_id, None);
}

async fn verify_webhooks_and_deliveries(repo: &PgAutomationRepo, pool: &sqlx::PgPool, now: i64) {
    let webhook = PgWebhookRow {
        id: "wh-01".to_owned(),
        name: "Ops Hook".to_owned(),
        url: "https://hooks.example.com/events".to_owned(),
        secret_ciphertext: "enc-v1:opaque-secret".to_owned(),
        events: vec!["alert.opened".to_owned(), "alert.closed".to_owned()],
        allow_private: false,
        enabled: true,
        max_attempts: 5,
        created_by: "admin-01".to_owned(),
        owner_user_id: Some("usr-01".to_owned()),
        created_by_key_id: Some("key-01".to_owned()),
        created_unix: now - 20,
        updated_unix: now - 20,
        last_triggered_unix: None,
    };
    repo.upsert_webhook(&webhook).await.expect("insert webhook");

    let updated = PgWebhookRow {
        name: "Ops Alert Hook".to_owned(),
        created_unix: now,
        updated_unix: now,
        last_triggered_unix: Some(now),
        ..webhook
    };
    repo.upsert_webhook(&updated).await.expect("update webhook");

    let hooks = repo.list_webhooks().await.expect("list webhooks");
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0].name, "Ops Alert Hook");
    assert_eq!(hooks[0].created_unix, now - 20);
    assert_eq!(hooks[0].last_triggered_unix, Some(now));
    assert_eq!(hooks[0].owner_user_id.as_deref(), Some("usr-01"));
    assert_eq!(hooks[0].created_by_key_id.as_deref(), Some("key-01"));
    assert!(!format!("{:?}", hooks[0]).contains("enc-v1:opaque-secret"));

    let pending = PgWebhookDeliveryRow {
        id: "del-01".to_owned(),
        webhook_id: "wh-01".to_owned(),
        event_type: "alert.opened".to_owned(),
        payload: json!({ "asset_id": "node-01" }),
        signature: "sha256=abc".to_owned(),
        status: "pending".to_owned(),
        attempt_count: 1,
        max_attempts: 5,
        http_status: None,
        last_error: String::new(),
        next_attempt_unix: now,
        created_unix: now,
        updated_unix: now,
        delivered_unix: None,
    };
    repo.record_webhook_delivery(&pending)
        .await
        .expect("record pending delivery");

    let delivered = PgWebhookDeliveryRow {
        status: "delivered".to_owned(),
        http_status: Some(200),
        updated_unix: now + 2,
        delivered_unix: Some(now + 2),
        ..pending
    };
    repo.record_webhook_delivery(&delivered)
        .await
        .expect("record delivered delivery");

    let (status, http_status, delivered_unix) =
        sqlx::query_as::<Postgres, (String, Option<i32>, Option<i64>)>(
            "SELECT status, http_status, delivered_unix FROM webhook_deliveries WHERE id = $1",
        )
        .bind("del-01")
        .fetch_one(pool)
        .await
        .expect("read recorded delivery");
    assert_eq!(status, "delivered");
    assert_eq!(http_status, Some(200));
    assert_eq!(delivered_unix, Some(now + 2));
}

async fn verify_job_queue_skip_locked_lifecycle(
    repo: &PgAutomationRepo,
    pool: &sqlx::PgPool,
    now: i64,
) {
    let low = sample_job("job-low", 1, 2, now, now);
    let high = sample_job("job-high", 3, 2, now, now + 1);
    let future = sample_job("job-future", 3, 2, now + 120, now + 2);
    let one_shot = sample_job("job-oneshot", 0, 1, now, now + 3);
    for job in [&low, &high, &future, &one_shot] {
        repo.enqueue_job(job).await.expect("enqueue job");
    }

    // Hold a row lock on `job-high` to verify claim_next_job skips locked rows.
    let mut lock_tx = pool.begin().await.expect("begin lock tx");
    let locked_id = sqlx::query_scalar::<Postgres, String>(
        "SELECT id FROM job_queue WHERE id = 'job-high' FOR UPDATE",
    )
    .fetch_one(&mut *lock_tx)
    .await
    .expect("lock high-priority job");
    assert_eq!(locked_id, "job-high");

    let skipped_claim = repo
        .claim_next_job(now, "lease-skip")
        .await
        .expect("claim while job-high is locked")
        .expect("job-low should be claimed");
    assert_eq!(skipped_claim.id, "job-low");
    assert_eq!(skipped_claim.attempts, 1);
    assert_eq!(skipped_claim.status, "running");
    lock_tx.rollback().await.expect("release lock tx");

    assert!(
        !repo
            .complete_job("job-low", "wrong-lease", now + 1)
            .await
            .expect("reject wrong lease on complete")
    );
    assert!(
        repo.complete_job("job-low", "lease-skip", now + 1)
            .await
            .expect("complete job-low")
    );

    let first_claim = repo
        .claim_next_job(now + 2, "lease-1")
        .await
        .expect("claim job-high attempt 1")
        .expect("job-high should be available");
    assert_eq!(first_claim.id, "job-high");
    assert_eq!(first_claim.attempts, 1);
    assert_eq!(first_claim.lock_token.as_deref(), Some("lease-1"));

    assert!(
        !repo
            .fail_job(
                "job-high",
                "wrong-lease",
                "ignored",
                Some(now + 30),
                now + 3
            )
            .await
            .expect("reject wrong lease on fail")
    );
    assert!(
        repo.fail_job(
            "job-high",
            "lease-1",
            "transient timeout",
            Some(now + 30),
            now + 3,
        )
        .await
        .expect("requeue job-high after transient failure")
    );

    let queued = repo
        .list_jobs(Some("queued"))
        .await
        .expect("list queued jobs");
    assert!(queued.iter().any(|j| {
        j.id == "job-high"
            && j.attempts == 1
            && j.available_unix == now + 30
            && j.last_error == "transient timeout"
    }));

    // Before retry_at_unix, the next ready job is `job-oneshot`.
    let oneshot_claim = repo
        .claim_next_job(now + 10, "lease-once")
        .await
        .expect("claim one-shot job")
        .expect("job-oneshot should be ready");
    assert_eq!(oneshot_claim.id, "job-oneshot");
    assert!(
        repo.fail_job(
            "job-oneshot",
            "lease-once",
            "fatal error",
            Some(now + 60),
            now + 11,
        )
        .await
        .expect("exhaust one-shot attempts")
    );
    let failed = repo
        .list_jobs(Some("failed"))
        .await
        .expect("list failed jobs");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].id, "job-oneshot");
    assert_eq!(failed[0].completed_unix, Some(now + 11));

    let second_claim = repo
        .claim_next_job(now + 30, "lease-2")
        .await
        .expect("claim job-high attempt 2")
        .expect("job-high retry should be ready");
    assert_eq!(second_claim.id, "job-high");
    assert_eq!(second_claim.attempts, 2);
    assert!(
        repo.complete_job("job-high", "lease-2", now + 31)
            .await
            .expect("complete job-high")
    );

    let succeeded = repo
        .list_jobs(Some("succeeded"))
        .await
        .expect("list succeeded jobs");
    assert_eq!(succeeded.len(), 2);
    assert!(
        repo.list_jobs(None)
            .await
            .expect("list all jobs")
            .iter()
            .any(|j| j.id == "job-future" && j.status == "queued")
    );
}

fn sample_job(
    id: &str,
    priority: i16,
    max_attempts: i32,
    available_unix: i64,
    created_unix: i64,
) -> PgJobRow {
    PgJobRow {
        id: id.to_owned(),
        kind: "action_run".to_owned(),
        priority,
        status: "queued".to_owned(),
        payload: json!({ "target": "node-01" }),
        attempts: 0,
        max_attempts,
        last_error: String::new(),
        available_unix,
        locked_unix: None,
        lock_token: None,
        completed_unix: None,
        cancelled_unix: None,
        created_unix,
        updated_unix: created_unix,
    }
}
