use super::{
    AuditChain, AuditFilter, GENESIS_PREV_HASH, LogBuffer, LogFilter, LogLevel,
    MIN_AUDIT_RETENTION_SECS, MetricPoint, NewAuditEntry, RetentionPolicy, SECS_PER_DAY,
    SECS_PER_HOUR, SyntheticCheck, SyntheticKind, SyntheticRegistry, SyntheticResult,
    TelemetryError, TelemetryStore, TelemetryWindow, compute_audit_entry_hash,
};

fn metric_point(asset_id: &str, metric: &str, value: f64, recorded_unix: i64) -> MetricPoint {
    MetricPoint {
        asset_id: asset_id.to_owned(),
        metric: metric.to_owned(),
        value,
        recorded_unix,
    }
}

fn http_check(id: &str) -> SyntheticCheck {
    SyntheticCheck {
        id: id.to_owned(),
        name: "Status endpoint".to_owned(),
        kind: SyntheticKind::Http,
        target: "https://status.example.com/health".to_owned(),
        interval_secs: 60,
        timeout_ms: 5_000,
        enabled: true,
    }
}

fn audit_input(actor: &str, action: &str, target: &str, created_unix: i64) -> NewAuditEntry {
    NewAuditEntry {
        actor: actor.to_owned(),
        action: action.to_owned(),
        target: target.to_owned(),
        outcome: "ok".to_owned(),
        detail: "updated".to_owned(),
        created_unix,
    }
}

/// Risk: NaN or infinite metric values corrupt rollup math and fail PostgreSQL CHECK constraints.
#[test]
fn telemetry_rejects_non_finite_values() {
    let mut store = TelemetryStore::new(4);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            store.ingest(metric_point("node-01", "cpu_used_percent", bad, 1_000)),
            Err(TelemetryError::NonFiniteMetricValue)
        );
    }
    assert!(store.is_empty());
}

/// Risk: broken ring-buffer eviction or window rollup math returns stale or miscalculated metrics.
#[test]
fn telemetry_ring_buffer_and_window_rollups() {
    let mut store = TelemetryStore::new(3);
    let now = 100_000;
    // Four samples with capacity 3 evicts the earliest entry (value 10.0).
    store
        .ingest(metric_point("node-01", "cpu_used_percent", 10.0, now - 500))
        .unwrap();
    store
        .ingest(metric_point(
            "node-01",
            "cpu_used_percent",
            20.0,
            now - 4 * SECS_PER_HOUR,
        ))
        .unwrap();
    store
        .ingest(metric_point("node-01", "cpu_used_percent", 50.0, now - 100))
        .unwrap();
    store
        .ingest(metric_point("node-01", "cpu_used_percent", 80.0, now - 10))
        .unwrap();

    assert_eq!(store.asset_len("node-01"), 3);

    let one_hour = store
        .query_rollup("node-01", "cpu_used_percent", TelemetryWindow::OneHour, now)
        .expect("1h rollup");
    assert_eq!(one_hour.count, 2);
    assert_eq!(one_hour.min, 50.0);
    assert_eq!(one_hour.max, 80.0);
    assert_eq!(one_hour.avg, 65.0);
    assert_eq!(one_hour.latest, 80.0);

    let six_hours = store
        .query_rollup(
            "node-01",
            "cpu_used_percent",
            TelemetryWindow::SixHours,
            now,
        )
        .expect("6h rollup");
    assert_eq!(six_hours.count, 3);
    assert_eq!(six_hours.min, 20.0);
    assert_eq!(six_hours.max, 80.0);
    assert_eq!(six_hours.avg, 50.0);
    assert_eq!(six_hours.latest, 80.0);

    assert_eq!(
        "24h".parse::<TelemetryWindow>(),
        Ok(TelemetryWindow::TwentyFourHours)
    );
    assert_eq!(
        "7d".parse::<TelemetryWindow>(),
        Ok(TelemetryWindow::SevenDays)
    );
    assert!(matches!(
        "30d".parse::<TelemetryWindow>(),
        Err(TelemetryError::InvalidWindow(_))
    ));
}

/// Risk: wrong log filter predicates hide warnings/errors or return out-of-window entries.
#[test]
fn log_buffer_bounds_and_filters_entries() {
    let mut buffer = LogBuffer::new(4);
    buffer
        .push("node-01", "agent", LogLevel::Debug, "poll started", 100)
        .unwrap();
    buffer
        .push("node-01", "agent", LogLevel::Info, "disk scan ok", 110)
        .unwrap();
    buffer
        .push("node-01", "agent", LogLevel::Warn, "Disk latency high", 120)
        .unwrap();
    buffer
        .push("node-02", "hub", LogLevel::Error, "Disk write failed", 130)
        .unwrap();
    buffer
        .push("node-01", "agent", LogLevel::Error, "Disk offline", 140)
        .unwrap();

    // Oldest debug entry evicted by capacity 4.
    assert_eq!(buffer.len(), 4);

    let matched = buffer.query(&LogFilter {
        asset_id: Some("node-01".to_owned()),
        source: Some("agent".to_owned()),
        min_level: Some(LogLevel::Warn),
        contains: Some("disk".to_owned()),
        since_unix: Some(120),
        limit: Some(1),
    });
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].message, "Disk offline");
    assert_eq!(matched[0].level, LogLevel::Error);

    let zero = buffer.query(&LogFilter {
        limit: Some(0),
        ..LogFilter::default()
    });
    assert!(zero.is_empty());
}

/// Risk: incorrect uptime or p95 latency stats misreport SLA status or accept invalid latencies.
#[test]
fn synthetic_registry_computes_uptime_and_p95_latency() {
    let mut registry = SyntheticRegistry::new(50);
    registry.register(http_check("chk-status")).unwrap();

    assert_eq!(
        registry.record_result(SyntheticResult {
            check_id: "missing".to_owned(),
            ok: true,
            latency_ms: Some(12.0),
            status_detail: "200".to_owned(),
            checked_unix: 100,
        }),
        Err(TelemetryError::SyntheticCheckNotFound("missing".to_owned()))
    );
    for bad_latency in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            registry.record_result(SyntheticResult {
                check_id: "chk-status".to_owned(),
                ok: false,
                latency_ms: Some(bad_latency),
                status_detail: "bad".to_owned(),
                checked_unix: 100,
            }),
            Err(TelemetryError::InvalidLatency)
        );
    }

    // 20 results: 19 ok, 1 timeout with no latency -> 95% uptime; latencies 1..=19 -> p95 is 19.0.
    for i in 1..=19_u32 {
        registry
            .record_result(SyntheticResult {
                check_id: "chk-status".to_owned(),
                ok: true,
                latency_ms: Some(f64::from(i)),
                status_detail: "200 OK".to_owned(),
                checked_unix: 1_000 + i64::from(i),
            })
            .unwrap();
    }
    registry
        .record_result(SyntheticResult {
            check_id: "chk-status".to_owned(),
            ok: false,
            latency_ms: None,
            status_detail: "timeout".to_owned(),
            checked_unix: 1_020,
        })
        .unwrap();

    let stats = registry
        .stats("chk-status", None)
        .unwrap()
        .expect("stats present");
    assert_eq!(stats.total, 20);
    assert_eq!(stats.ok_count, 19);
    assert_eq!(stats.uptime_percent, 95.0);
    assert_eq!(stats.p95_latency_ms, Some(19.0));
}

/// Risk: retention miscalculations delete fresh data or shorten the audit window below 30 days.
#[test]
fn retention_policy_validates_audit_floor_and_prunes_deterministically() {
    let too_short = RetentionPolicy {
        audit_secs: MIN_AUDIT_RETENTION_SECS - 1,
        ..RetentionPolicy::default()
    };
    assert!(matches!(
        too_short.validate(),
        Err(TelemetryError::InvalidRetention(_))
    ));

    let policy = RetentionPolicy {
        telemetry_secs: 2 * SECS_PER_DAY,
        logs_secs: SECS_PER_DAY,
        synthetic_secs: 3 * SECS_PER_DAY,
        audit_secs: 30 * SECS_PER_DAY,
    };
    let now = 100 * SECS_PER_DAY;
    let cutoffs = policy.cutoffs(now).unwrap();
    assert_eq!(cutoffs.telemetry_before_unix, 98 * SECS_PER_DAY);
    assert_eq!(cutoffs.logs_before_unix, 99 * SECS_PER_DAY);
    assert_eq!(cutoffs.synthetic_before_unix, 97 * SECS_PER_DAY);
    assert_eq!(cutoffs.audit_before_unix, 70 * SECS_PER_DAY);

    let mut telemetry = TelemetryStore::new(10);
    telemetry
        .ingest(metric_point(
            "node-01",
            "cpu_used_percent",
            12.0,
            cutoffs.telemetry_before_unix - 1,
        ))
        .unwrap();
    telemetry
        .ingest(metric_point(
            "node-01",
            "cpu_used_percent",
            22.0,
            cutoffs.telemetry_before_unix,
        ))
        .unwrap();

    let mut logs = LogBuffer::new(10);
    logs.push(
        "node-01",
        "agent",
        LogLevel::Info,
        "old",
        cutoffs.logs_before_unix - 1,
    )
    .unwrap();
    logs.push(
        "node-01",
        "agent",
        LogLevel::Info,
        "keep",
        cutoffs.logs_before_unix,
    )
    .unwrap();

    let mut synthetic = SyntheticRegistry::new(10);
    synthetic.register(http_check("chk-1")).unwrap();
    synthetic
        .record_result(SyntheticResult {
            check_id: "chk-1".to_owned(),
            ok: true,
            latency_ms: Some(5.0),
            status_detail: "200".to_owned(),
            checked_unix: cutoffs.synthetic_before_unix - 1,
        })
        .unwrap();
    synthetic
        .record_result(SyntheticResult {
            check_id: "chk-1".to_owned(),
            ok: true,
            latency_ms: Some(6.0),
            status_detail: "200".to_owned(),
            checked_unix: cutoffs.synthetic_before_unix,
        })
        .unwrap();

    let summary = policy
        .prune(now, &mut telemetry, &mut logs, &mut synthetic)
        .unwrap();
    assert_eq!(summary.telemetry_deleted, 1);
    assert_eq!(summary.logs_deleted, 1);
    assert_eq!(summary.synthetic_deleted, 1);
    assert_eq!(summary.total_deleted(), 3);
    assert_eq!(telemetry.len(), 1);
    assert_eq!(logs.len(), 1);
    assert_eq!(synthetic.results("chk-1", None).unwrap().len(), 1);
}

/// Risk: undetected modification, deletion, or reordering of audit rows hides privileged tampering.
#[test]
fn audit_chain_verifies_and_detects_tampering() {
    let mut chain = AuditChain::new();
    let e1 = chain
        .append(audit_input("alice", "device.update", "nas01", 100))
        .unwrap();
    let e2 = chain
        .append(audit_input("bob", "alert.ack", "node-01", 200))
        .unwrap();
    let e3 = chain
        .append(audit_input("alice", "check.create", "chk-1", 300))
        .unwrap();

    assert_eq!(e1.seq, 1);
    assert_eq!(e1.prev_hash, GENESIS_PREV_HASH);
    assert_eq!(e2.prev_hash, e1.entry_hash);
    assert_eq!(e3.prev_hash, e2.entry_hash);
    chain.verify_chain().expect("clean chain");

    let filtered = chain.query(&AuditFilter {
        actor: Some("alice".to_owned()),
        since_unix: Some(150),
        ..AuditFilter::default()
    });
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].seq, 3);

    // Modified field.
    let mut modified = chain.entries().to_vec();
    modified[1].detail = "forged".to_owned();
    assert!(matches!(
        AuditChain::verify_entries(&modified),
        Err(TelemetryError::AuditIntegrity { seq: 2, .. })
    ));

    // Deleted middle entry.
    let mut deleted_mid = chain.entries().to_vec();
    deleted_mid.remove(1);
    assert!(matches!(
        AuditChain::verify_entries(&deleted_mid),
        Err(TelemetryError::AuditIntegrity { seq: 3, .. })
    ));

    // Deleted first entry.
    let mut deleted_head = chain.entries().to_vec();
    deleted_head.remove(0);
    assert!(matches!(
        AuditChain::verify_entries(&deleted_head),
        Err(TelemetryError::AuditIntegrity { seq: 2, .. })
    ));

    // Reordered entries.
    let mut reordered = chain.entries().to_vec();
    reordered.swap(0, 1);
    assert!(matches!(
        AuditChain::verify_entries(&reordered),
        Err(TelemetryError::AuditIntegrity { seq: 2, .. })
    ));

    // Recomputed entry hash with broken prev_hash link.
    let mut bad_prev = chain.entries().to_vec();
    bad_prev[1].prev_hash = GENESIS_PREV_HASH.to_owned();
    bad_prev[1].entry_hash = compute_audit_entry_hash(
        bad_prev[1].seq,
        &bad_prev[1].actor,
        &bad_prev[1].action,
        &bad_prev[1].target,
        &bad_prev[1].outcome,
        &bad_prev[1].detail,
        bad_prev[1].created_unix,
        &bad_prev[1].prev_hash,
    );
    assert!(matches!(
        AuditChain::verify_entries(&bad_prev),
        Err(TelemetryError::AuditIntegrity { seq: 2, .. })
    ));

    // Reconstruction rejects a tampered chain.
    assert!(AuditChain::from_entries(modified).is_err());
}
