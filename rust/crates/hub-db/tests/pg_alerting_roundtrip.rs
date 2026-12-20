//! Live PostgreSQL round-trip test for alert rules, silences, incidents, and notes.

use labtether_hub_db::pg_alerting::{
    PgAlertRuleRow, PgAlertSilenceRow, PgAlertingRepo, PgIncidentRow,
};
use labtether_hub_db::{PostgresStore, StoreError};
use sqlx::Postgres;

/// Risk: SQL queries, CHECK constraints, partial unique indexes, or cascade rules in
/// `0005_alerting_rules_incidents.sql` could drift from `PgAlertingRepo` against real Postgres.
#[tokio::test]
async fn postgres_alerting_rules_silences_incidents_and_notes_round_trip() {
    let database_url = std::env::var("LABTETHER_TEST_DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let Some(database_url) = database_url else {
        eprintln!("skipping pg_alerting_roundtrip: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let store = PostgresStore::connect_and_migrate(&database_url)
        .await
        .expect("connect and run migrations");
    PostgresStore::migrate(store.pool())
        .await
        .expect("migrations must be idempotent");
    truncate_alerting(store.pool()).await;

    let repo = PgAlertingRepo::new(store.pool().clone());

    let (cpu_rule_updated, disk_rule) = verify_rules(&repo).await;
    let (rule_silence, global_silence) = verify_silences(&repo).await;
    let (inc_one, inc_two) = verify_incidents_and_notes(&repo).await;

    // Deleting a rule must remove its rule-scoped silences while keeping incidents and notes.
    assert!(
        repo.delete_rule("rule-cpu-high")
            .await
            .expect("delete rule")
    );
    assert!(
        !repo
            .delete_rule("rule-cpu-high")
            .await
            .expect("delete missing rule")
    );
    assert_eq!(
        repo.list_rules().await.expect("list remaining rules"),
        vec![disk_rule]
    );
    assert_eq!(
        repo.list_incidents(None)
            .await
            .expect("list incidents after delete"),
        vec![inc_two, inc_one]
    );
    assert_eq!(
        repo.list_incident_notes("inc-01")
            .await
            .expect("notes after rule delete")
            .len(),
        2
    );

    let rule_silence_count =
        sqlx::query_scalar::<Postgres, i64>("SELECT COUNT(*) FROM alert_silences WHERE id = $1")
            .bind(&rule_silence.id)
            .fetch_one(store.pool())
            .await
            .expect("count cascaded silence");
    assert_eq!(rule_silence_count, 0);

    let global_silence_count =
        sqlx::query_scalar::<Postgres, i64>("SELECT COUNT(*) FROM alert_silences WHERE id = $1")
            .bind(&global_silence.id)
            .fetch_one(store.pool())
            .await
            .expect("count global silence");
    assert_eq!(global_silence_count, 1);

    assert_eq!(cpu_rule_updated.created_unix, 1_700_000_000);
    truncate_alerting(store.pool()).await;
}

async fn verify_rules(repo: &PgAlertingRepo) -> (PgAlertRuleRow, PgAlertRuleRow) {
    let cpu_rule = PgAlertRuleRow {
        id: "rule-cpu-high".to_owned(),
        name: "High CPU".to_owned(),
        metric: "cpu.utilization".to_owned(),
        comparator: "gte".to_owned(),
        threshold: 90.0,
        for_secs: 300,
        severity: "critical".to_owned(),
        scope_asset_id: Some("node-01".to_owned()),
        enabled: true,
        created_unix: 1_700_000_000,
        updated_unix: 1_700_000_000,
    };
    let disk_rule = PgAlertRuleRow {
        id: "rule-disk-warn".to_owned(),
        name: "Disk usage".to_owned(),
        metric: "disk.used_pct".to_owned(),
        comparator: "gt".to_owned(),
        threshold: 80.5,
        for_secs: 0,
        severity: "warning".to_owned(),
        scope_asset_id: None,
        enabled: true,
        created_unix: 1_700_000_005,
        updated_unix: 1_700_000_005,
    };
    assert_eq!(
        repo.upsert_rule(&cpu_rule).await.expect("insert cpu rule"),
        cpu_rule
    );
    assert_eq!(
        repo.upsert_rule(&disk_rule)
            .await
            .expect("insert disk rule"),
        disk_rule
    );
    assert_eq!(
        repo.list_rules().await.expect("list rules"),
        vec![cpu_rule.clone(), disk_rule.clone()]
    );

    let cpu_edit = PgAlertRuleRow {
        name: "Sustained high CPU".to_owned(),
        threshold: 92.5,
        created_unix: 1_700_000_999,
        updated_unix: 1_700_000_050,
        ..cpu_rule.clone()
    };
    let cpu_updated = repo.upsert_rule(&cpu_edit).await.expect("update cpu rule");
    assert_eq!(cpu_updated.created_unix, 1_700_000_000);
    assert_eq!(cpu_updated.updated_unix, 1_700_000_050);
    assert_eq!(cpu_updated.name, "Sustained high CPU");
    assert_eq!(cpu_updated.threshold, 92.5);

    let nan_rule = PgAlertRuleRow {
        id: "rule-bad-nan".to_owned(),
        threshold: f64::NAN,
        ..disk_rule.clone()
    };
    assert!(matches!(
        repo.upsert_rule(&nan_rule).await,
        Err(StoreError::Database(_))
    ));

    let bad_cmp = PgAlertRuleRow {
        id: "rule-bad-cmp".to_owned(),
        comparator: "neq".to_owned(),
        ..disk_rule.clone()
    };
    assert!(matches!(
        repo.upsert_rule(&bad_cmp).await,
        Err(StoreError::Database(_))
    ));

    let bad_sev = PgAlertRuleRow {
        id: "rule-bad-sev".to_owned(),
        severity: "urgent".to_owned(),
        ..disk_rule.clone()
    };
    assert!(matches!(
        repo.upsert_rule(&bad_sev).await,
        Err(StoreError::Database(_))
    ));

    let bad_for = PgAlertRuleRow {
        id: "rule-bad-for".to_owned(),
        for_secs: -1,
        ..disk_rule.clone()
    };
    assert!(matches!(
        repo.upsert_rule(&bad_for).await,
        Err(StoreError::Database(_))
    ));

    (cpu_updated, disk_rule)
}

async fn verify_silences(repo: &PgAlertingRepo) -> (PgAlertSilenceRow, PgAlertSilenceRow) {
    let invalid_window = PgAlertSilenceRow {
        id: "silence-bad".to_owned(),
        asset_id: None,
        rule_id: None,
        reason: "invalid".to_owned(),
        starts_unix: 1_700_000_200,
        ends_unix: 1_700_000_200,
        created_by: "demo-admin".to_owned(),
        cancelled: false,
    };
    assert!(matches!(
        repo.insert_silence(&invalid_window).await,
        Err(StoreError::Database(_))
    ));

    let rule_silence = PgAlertSilenceRow {
        id: "silence-1".to_owned(),
        asset_id: Some("node-01".to_owned()),
        rule_id: Some("rule-cpu-high".to_owned()),
        reason: "kernel patch".to_owned(),
        starts_unix: 1_700_000_100,
        ends_unix: 1_700_000_200,
        created_by: "demo-admin".to_owned(),
        cancelled: false,
    };
    let global_silence = PgAlertSilenceRow {
        id: "silence-2".to_owned(),
        asset_id: None,
        rule_id: None,
        reason: "rack maintenance".to_owned(),
        starts_unix: 1_700_000_150,
        ends_unix: 1_700_000_300,
        created_by: "demo-admin".to_owned(),
        cancelled: false,
    };
    assert_eq!(
        repo.insert_silence(&rule_silence)
            .await
            .expect("insert rule silence"),
        rule_silence
    );
    assert_eq!(
        repo.insert_silence(&global_silence)
            .await
            .expect("insert global silence"),
        global_silence
    );

    assert!(
        repo.list_active_silences(1_700_000_099)
            .await
            .expect("before start")
            .is_empty()
    );
    assert_eq!(
        repo.list_active_silences(1_700_000_100)
            .await
            .expect("at start"),
        vec![rule_silence.clone()]
    );
    assert_eq!(
        repo.list_active_silences(1_700_000_175)
            .await
            .expect("overlap"),
        vec![rule_silence.clone(), global_silence.clone()]
    );
    assert_eq!(
        repo.list_active_silences(1_700_000_200)
            .await
            .expect("first ended"),
        vec![global_silence.clone()]
    );
    assert!(
        repo.list_active_silences(1_700_000_300)
            .await
            .expect("all ended")
            .is_empty()
    );

    assert!(matches!(
        repo.cancel_silence("missing").await,
        Err(StoreError::NotFound(_))
    ));
    let cancelled = repo
        .cancel_silence("silence-1")
        .await
        .expect("cancel silence");
    assert!(cancelled.cancelled);
    assert_eq!(
        repo.list_active_silences(1_700_000_175)
            .await
            .expect("after cancel"),
        vec![global_silence.clone()]
    );

    (cancelled, global_silence)
}

async fn verify_incidents_and_notes(repo: &PgAlertingRepo) -> (PgIncidentRow, PgIncidentRow) {
    let base = PgIncidentRow {
        id: "inc-01".to_owned(),
        rule_id: "rule-cpu-high".to_owned(),
        asset_id: "node-01".to_owned(),
        severity: "critical".to_owned(),
        state: "open".to_owned(),
        title: "High CPU on node-01".to_owned(),
        summary: "cpu.utilization >= 92.5 (observed 95.0)".to_owned(),
        opened_unix: 1_700_000_110,
        acknowledged_unix: None,
        resolved_unix: None,
        silenced: true,
    };

    let bad_ack = PgIncidentRow {
        id: "inc-bad-1".to_owned(),
        state: "acknowledged".to_owned(),
        ..base.clone()
    };
    let bad_res = PgIncidentRow {
        id: "inc-bad-2".to_owned(),
        state: "resolved".to_owned(),
        ..base.clone()
    };
    let bad_open = PgIncidentRow {
        id: "inc-bad-3".to_owned(),
        resolved_unix: Some(1_700_000_115),
        ..base.clone()
    };
    assert!(matches!(
        repo.open_incident(&bad_ack).await,
        Err(StoreError::Database(_))
    ));
    assert!(matches!(
        repo.open_incident(&bad_res).await,
        Err(StoreError::Database(_))
    ));
    assert!(matches!(
        repo.open_incident(&bad_open).await,
        Err(StoreError::Database(_))
    ));

    assert_eq!(
        repo.open_incident(&base).await.expect("open incident"),
        base
    );

    let duplicate = PgIncidentRow {
        id: "inc-dup".to_owned(),
        opened_unix: 1_700_000_112,
        ..base.clone()
    };
    assert!(matches!(
        repo.open_incident(&duplicate).await,
        Err(StoreError::Database(_))
    ));

    assert!(matches!(
        repo.acknowledge_incident("missing", 1_700_000_120).await,
        Err(StoreError::NotFound(_))
    ));
    let acked = repo
        .acknowledge_incident("inc-01", 1_700_000_120)
        .await
        .expect("ack incident");
    assert_eq!(acked.state, "acknowledged");
    assert_eq!(acked.acknowledged_unix, Some(1_700_000_120));

    let reacked = repo
        .acknowledge_incident("inc-01", 1_700_000_125)
        .await
        .expect("re-ack incident");
    assert_eq!(reacked.acknowledged_unix, Some(1_700_000_120));
    assert!(matches!(
        repo.open_incident(&duplicate).await,
        Err(StoreError::Database(_))
    ));

    assert!(matches!(
        repo.add_incident_note("missing", "demo-admin", "check", 1_700_000_130)
            .await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        repo.add_incident_note("inc-01", "   ", "blank author", 1_700_000_130)
            .await,
        Err(StoreError::Database(_))
    ));
    let note_1 = repo
        .add_incident_note(
            "inc-01",
            "demo-admin",
            "Checked load average",
            1_700_000_130,
        )
        .await
        .expect("add note 1");
    let note_2 = repo
        .add_incident_note("inc-01", "demo-admin", "Restarted worker", 1_700_000_130)
        .await
        .expect("add note 2");
    assert!(note_1.id > 0 && note_2.id > note_1.id);
    assert_eq!(
        repo.list_incident_notes("inc-01")
            .await
            .expect("list notes"),
        vec![note_1, note_2]
    );

    assert!(
        repo.list_incidents(Some("open"))
            .await
            .expect("list open")
            .is_empty()
    );
    assert_eq!(
        repo.list_incidents(Some("acknowledged"))
            .await
            .expect("list acked"),
        vec![acked]
    );

    assert!(matches!(
        repo.resolve_incident("missing", 1_700_000_180).await,
        Err(StoreError::NotFound(_))
    ));
    let resolved = repo
        .resolve_incident("inc-01", 1_700_000_180)
        .await
        .expect("resolve incident");
    assert_eq!(resolved.state, "resolved");
    assert_eq!(resolved.acknowledged_unix, Some(1_700_000_120));
    assert_eq!(resolved.resolved_unix, Some(1_700_000_180));

    let reresolved = repo
        .resolve_incident("inc-01", 1_700_000_190)
        .await
        .expect("re-resolve incident");
    assert_eq!(reresolved.resolved_unix, Some(1_700_000_180));
    assert!(matches!(
        repo.acknowledge_incident("inc-01", 1_700_000_195).await,
        Err(StoreError::NotFound(_))
    ));

    let inc_two = PgIncidentRow {
        id: "inc-02".to_owned(),
        opened_unix: 1_700_000_210,
        silenced: false,
        ..base
    };
    assert_eq!(
        repo.open_incident(&inc_two)
            .await
            .expect("reopen after resolve"),
        inc_two
    );
    assert_eq!(
        repo.list_incidents(Some("resolved"))
            .await
            .expect("list resolved"),
        vec![resolved.clone()]
    );
    assert_eq!(
        repo.list_incidents(None).await.expect("list all incidents"),
        vec![inc_two.clone(), resolved.clone()]
    );

    (resolved, inc_two)
}

async fn truncate_alerting(pool: &sqlx::PgPool) {
    sqlx::query::<Postgres>(
        "TRUNCATE TABLE incident_notes, incidents, alert_silences, alert_rules RESTART IDENTITY CASCADE",
    )
    .execute(pool)
    .await
    .expect("truncate alerting tables");
}
