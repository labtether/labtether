use super::{
    AlertRule, AlertSilence, AlertingEngine, AlertingError, Comparator, IncidentState,
    MetricSample, NotificationEventKind, Severity,
};

fn rule(id: &str, comparator: Comparator, threshold: f64, for_secs: u64) -> AlertRule {
    AlertRule {
        id: id.to_owned(),
        name: "High CPU".to_owned(),
        metric: "cpu_percent".to_owned(),
        comparator,
        threshold,
        for_secs,
        severity: Severity::Critical,
        scope_asset_id: None,
        enabled: true,
        created_unix: 1_000,
        updated_unix: 1_000,
    }
}

fn sample(asset_id: &str, metric: &str, value: f64, timestamp_unix: i64) -> MetricSample {
    MetricSample {
        asset_id: asset_id.to_owned(),
        metric: metric.to_owned(),
        value,
        timestamp_unix,
    }
}

fn silence(
    id: &str,
    rule_id: Option<&str>,
    asset_id: Option<&str>,
    starts_unix: i64,
    ends_unix: i64,
) -> AlertSilence {
    AlertSilence {
        id: id.to_owned(),
        asset_id: asset_id.map(str::to_owned),
        rule_id: rule_id.map(str::to_owned),
        reason: "planned reboot".to_owned(),
        starts_unix,
        ends_unix,
        created_by: "alice".to_owned(),
        cancelled: false,
    }
}

/// Risk: threshold comparators misclassifying boundary values or NaN/Inf silently
/// firing alerts or masking real breaches.
#[test]
fn comparator_boundary_and_non_finite_values() {
    assert!(Comparator::Gt.matches(90.1, 90.0));
    assert!(!Comparator::Gt.matches(90.0, 90.0));
    assert!(Comparator::Gte.matches(90.0, 90.0));
    assert!(!Comparator::Gte.matches(89.9, 90.0));
    assert!(Comparator::Lt.matches(19.9, 20.0));
    assert!(!Comparator::Lt.matches(20.0, 20.0));
    assert!(Comparator::Lte.matches(20.0, 20.0));
    assert!(!Comparator::Lte.matches(20.1, 20.0));
    assert!(Comparator::Eq.matches(1.0, 1.0));
    assert!(Comparator::Eq.matches(-0.0, 0.0));
    assert!(!Comparator::Eq.matches(1.0 + f64::EPSILON, 1.0));
    assert!(!Comparator::Eq.matches(f64::EPSILON, 0.0));

    for cmp in [
        Comparator::Gt,
        Comparator::Gte,
        Comparator::Lt,
        Comparator::Lte,
        Comparator::Eq,
    ] {
        assert!(!cmp.matches(f64::NAN, 10.0));
        assert!(!cmp.matches(10.0, f64::NAN));
        assert!(!cmp.matches(f64::INFINITY, 10.0));
        assert!(!cmp.matches(f64::NEG_INFINITY, 10.0));
    }
}

/// Risk: brief metric spikes opening noisy incidents or failing to reset the pending
/// timer when the metric recovers before `for_secs` elapses.
#[test]
fn sustained_pending_window_prevents_flapping() {
    let mut engine = AlertingEngine::new();
    engine
        .create_rule(rule("r-cpu", Comparator::Gte, 90.0, 60))
        .unwrap();

    // First breach starts the pending clock; no incident yet.
    assert!(
        engine
            .evaluate_sample(&sample("Node-01", "cpu_percent", 95.0, 1_000), 1_000, false)
            .unwrap()
            .is_empty()
    );
    assert!(engine.list_incidents(None).is_empty());

    // Still inside the 60s window at +59s.
    assert!(
        engine
            .evaluate_sample(&sample("Node-01", "cpu_percent", 96.0, 1_059), 1_059, false)
            .unwrap()
            .is_empty()
    );
    assert!(engine.list_incidents(None).is_empty());

    // Recovery resets the pending window before firing.
    assert!(
        engine
            .evaluate_sample(&sample("Node-01", "cpu_percent", 40.0, 1_060), 1_060, false)
            .unwrap()
            .is_empty()
    );
    assert!(engine.list_incidents(None).is_empty());

    // A new breach must wait another full 60s.
    assert!(
        engine
            .evaluate_sample(&sample("node-01", "cpu_percent", 92.0, 1_070), 1_070, false)
            .unwrap()
            .is_empty()
    );
    assert!(
        engine
            .evaluate_sample(&sample("node-01", "cpu_percent", 92.0, 1_129), 1_129, false)
            .unwrap()
            .is_empty()
    );
    let fired = engine
        .evaluate_sample(&sample("node-01", "cpu_percent", 92.0, 1_130), 1_130, false)
        .unwrap();
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].event, NotificationEventKind::Fired);
    assert_eq!(fired[0].rule_id, "r-cpu");
    assert_eq!(fired[0].asset_id, "node-01");
    assert_eq!(fired[0].severity, Severity::Critical);
    assert_eq!(fired[0].occurred_unix, 1_130);
    assert_eq!(engine.list_incidents(Some(IncidentState::Open)).len(), 1);
}

/// Risk: repeated breaching samples emitting notification storms or wiping an
/// active acknowledgement, or recovery failing to emit a single resolved notice.
#[test]
fn notification_deduplication_and_auto_resolve() {
    let mut engine = AlertingEngine::new();
    engine
        .create_rule(rule("r-cpu", Comparator::Gt, 80.0, 0))
        .unwrap();

    let first = engine
        .evaluate_sample(&sample("nas01", "cpu_percent", 88.0, 2_000), 2_000, false)
        .unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].event, NotificationEventKind::Fired);
    let incident_id = first[0].incident_id.clone();

    // Repeated breach emits nothing and creates no second incident.
    assert!(
        engine
            .evaluate_sample(&sample("nas01", "cpu_percent", 93.0, 2_010), 2_010, false)
            .unwrap()
            .is_empty()
    );
    assert_eq!(engine.list_incidents(None).len(), 1);

    // Acknowledge persists across further breaching samples.
    let acked = engine.acknowledge_incident(&incident_id, 2_020).unwrap();
    assert_eq!(acked.state, IncidentState::Acknowledged);
    assert_eq!(acked.acknowledged_unix, Some(2_020));
    assert!(
        engine
            .evaluate_sample(&sample("nas01", "cpu_percent", 91.0, 2_030), 2_030, false)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        engine.get_incident(&incident_id).unwrap().state,
        IncidentState::Acknowledged
    );

    // Recovery auto-resolves and emits one Resolved notification.
    let resolved = engine
        .evaluate_sample(&sample("nas01", "cpu_percent", 55.0, 2_040), 2_040, false)
        .unwrap();
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].event, NotificationEventKind::Resolved);
    assert_eq!(resolved[0].incident_id, incident_id);
    let stored = engine.get_incident(&incident_id).unwrap();
    assert_eq!(stored.state, IncidentState::Resolved);
    assert_eq!(stored.acknowledged_unix, Some(2_020));
    assert_eq!(stored.resolved_unix, Some(2_040));

    // Additional healthy samples emit nothing.
    assert!(
        engine
            .evaluate_sample(&sample("nas01", "cpu_percent", 50.0, 2_050), 2_050, false)
            .unwrap()
            .is_empty()
    );
}

/// Risk: silences failing to match scoped assets/rules, failing to suppress
/// notifications, staying active after expiry/cancellation, or leaking orphan
/// Resolved notifications after the silence expires.
#[test]
fn silence_matching_suppression_expiry_and_cancel() {
    let mut engine = AlertingEngine::new();
    engine
        .create_rule(rule("r-cpu", Comparator::Gt, 80.0, 0))
        .unwrap();
    engine
        .create_silence(silence("s-1", Some("r-cpu"), Some("Node-01"), 3_000, 3_100))
        .unwrap();

    assert!(!engine.is_silenced("r-cpu", "node-01", 2_999));
    assert!(engine.is_silenced("r-cpu", "node-01", 3_000));
    assert!(engine.is_silenced("r-cpu", "Node-01", 3_099));
    assert!(!engine.is_silenced("r-cpu", "node-01", 3_100));
    assert!(!engine.is_silenced("r-other", "node-01", 3_050));
    assert!(!engine.is_silenced("r-cpu", "node-02", 3_050));

    // Incident still opens during silence, flagged silenced, with no notification.
    let during = engine
        .evaluate_sample(&sample("node-01", "cpu_percent", 90.0, 3_010), 3_010, false)
        .unwrap();
    assert!(during.is_empty());
    let open = engine.list_incidents(Some(IncidentState::Open));
    assert_eq!(open.len(), 1);
    assert!(open[0].silenced);

    // Resolving after silence expiry must not emit an orphan Resolved notification.
    let after_expiry = engine
        .evaluate_sample(&sample("node-01", "cpu_percent", 20.0, 3_100), 3_100, false)
        .unwrap();
    assert!(after_expiry.is_empty());
    assert_eq!(
        engine.list_incidents(Some(IncidentState::Resolved)).len(),
        1
    );

    // Cancelling an active silence lifts suppression immediately.
    engine
        .create_silence(silence("s-2", None, None, 4_000, 4_200))
        .unwrap();
    assert!(engine.is_silenced("r-cpu", "node-02", 4_050));
    let cancelled = engine.cancel_silence("s-2").unwrap();
    assert!(cancelled.cancelled);
    assert!(!engine.is_silenced("r-cpu", "node-02", 4_050));

    let after_cancel = engine
        .evaluate_sample(&sample("node-02", "cpu_percent", 95.0, 4_060), 4_060, false)
        .unwrap();
    assert_eq!(after_cancel.len(), 1);
    assert_eq!(after_cancel[0].event, NotificationEventKind::Fired);
}

/// Risk: maintenance windows paging operators during planned work or falsely
/// marking incidents as silenced.
#[test]
fn maintenance_suppresses_notifications_without_marking_silenced() {
    let mut engine = AlertingEngine::new();
    engine
        .create_rule(rule("r-cpu", Comparator::Gt, 80.0, 0))
        .unwrap();

    let fired = engine
        .evaluate_sample(&sample("db01", "cpu_percent", 99.0, 5_000), 5_000, true)
        .unwrap();
    assert!(fired.is_empty());
    let incident = &engine.list_incidents(Some(IncidentState::Open))[0];
    assert!(!incident.silenced);

    let resolved = engine
        .evaluate_sample(&sample("db01", "cpu_percent", 20.0, 5_060), 5_060, false)
        .unwrap();
    assert!(resolved.is_empty());

    // A fresh breach outside maintenance notifies normally; resolving during
    // maintenance suppresses the Resolved notification.
    let second = engine
        .evaluate_sample(&sample("db01", "cpu_percent", 99.0, 5_100), 5_100, false)
        .unwrap();
    assert_eq!(second.len(), 1);
    let suppressed_resolve = engine
        .evaluate_sample(&sample("db01", "cpu_percent", 20.0, 5_160), 5_160, true)
        .unwrap();
    assert!(suppressed_resolve.is_empty());
}

/// Risk: invalid transitions on resolved incidents, missing note validation,
/// or out-of-order incident notes corrupting incident history.
#[test]
fn incident_acknowledge_resolve_and_note_lifecycle() {
    let mut engine = AlertingEngine::new();
    engine
        .create_rule(rule("r-cpu", Comparator::Gt, 80.0, 0))
        .unwrap();

    let fired = engine
        .evaluate_sample(&sample("nas01", "cpu_percent", 91.0, 6_000), 6_000, false)
        .unwrap();
    let id = &fired[0].incident_id;

    let n1 = engine
        .add_note(id, "alice", "Checking backup job", 6_010)
        .unwrap();
    let n2 = engine
        .add_note(id, "bob", "Backup finished; load dropping", 6_020)
        .unwrap();
    assert_eq!(n1.id, 1);
    assert_eq!(n2.id, 2);
    assert_eq!(engine.list_notes(id).len(), 2);
    assert!(matches!(
        engine.add_note(id, " ", "text", 6_030),
        Err(AlertingError::InvalidNote(_))
    ));
    assert!(matches!(
        engine.add_note(id, "alice", "   ", 6_030),
        Err(AlertingError::InvalidNote(_))
    ));

    let acked = engine.acknowledge_incident(id, 6_040).unwrap();
    assert_eq!(acked.acknowledged_unix, Some(6_040));
    // Repeat acknowledge keeps original timestamp.
    assert_eq!(
        engine
            .acknowledge_incident(id, 6_050)
            .unwrap()
            .acknowledged_unix,
        Some(6_040)
    );

    let resolved = engine.resolve_incident(id, 6_060).unwrap();
    assert_eq!(resolved.state, IncidentState::Resolved);
    assert_eq!(resolved.resolved_unix, Some(6_060));
    // Resolved incidents cannot move back to acknowledged.
    assert_eq!(
        engine.acknowledge_incident(id, 6_070).unwrap_err(),
        AlertingError::InvalidTransition {
            from: IncidentState::Resolved,
            to: IncidentState::Acknowledged,
        }
    );
}

/// Risk: updating or deleting a rule leaving stale pending timers or rule-scoped
/// silences that misbehave when a rule is re-enabled or its ID is reused.
#[test]
fn rule_crud_clears_pending_state_and_cascades_rule_silences() {
    let mut engine = AlertingEngine::new();
    let mut r = rule("r-cpu", Comparator::Gt, 80.0, 60);
    r.scope_asset_id = Some("Node-01".to_owned());
    let created = engine.create_rule(r.clone()).unwrap();
    assert_eq!(created.scope_asset_id.as_deref(), Some("node-01"));
    assert_eq!(
        engine.create_rule(r).unwrap_err(),
        AlertingError::DuplicateRule("r-cpu".to_owned())
    );

    // Other asset is ignored because of scope_asset_id.
    assert!(
        engine
            .evaluate_sample(&sample("node-02", "cpu_percent", 99.0, 7_000), 7_000, false)
            .unwrap()
            .is_empty()
    );
    assert!(
        engine
            .evaluate_sample(&sample("node-01", "cpu_percent", 99.0, 7_000), 7_000, false)
            .unwrap()
            .is_empty()
    );

    // Disabling clears pending state so re-enabling starts a fresh 60s window.
    let mut disabled = created.clone();
    disabled.enabled = false;
    disabled.created_unix = 9_999;
    let updated = engine.update_rule(disabled).unwrap();
    assert_eq!(updated.created_unix, 1_000);

    let mut reenabled = updated;
    reenabled.enabled = true;
    engine.update_rule(reenabled).unwrap();
    assert!(
        engine
            .evaluate_sample(&sample("node-01", "cpu_percent", 99.0, 7_060), 7_060, false)
            .unwrap()
            .is_empty()
    );

    // Deleting a rule removes rule-scoped silences (matching SQL ON DELETE CASCADE)
    // while keeping global silences.
    engine
        .create_silence(silence("s-rule", Some("r-cpu"), None, 7_000, 8_000))
        .unwrap();
    engine
        .create_silence(silence("s-global", None, None, 7_000, 8_000))
        .unwrap();
    engine.delete_rule("r-cpu").unwrap();
    assert!(engine.get_silence("s-rule").is_none());
    assert!(engine.get_silence("s-global").is_some());
    assert_eq!(
        engine.delete_rule("r-cpu").unwrap_err(),
        AlertingError::RuleNotFound("r-cpu".to_owned())
    );
}

/// Risk: non-finite thresholds/samples, blank scope IDs, inverted silence windows,
/// or backward clock skew during a pending window corrupting alert evaluation.
#[test]
fn rejects_invalid_inputs_and_handles_backward_clock_skew() {
    let mut engine = AlertingEngine::new();

    let mut nan_rule = rule("r-nan", Comparator::Gt, f64::NAN, 0);
    assert!(matches!(
        engine.create_rule(nan_rule.clone()),
        Err(AlertingError::InvalidRule(_))
    ));
    nan_rule.threshold = 80.0;
    nan_rule.scope_asset_id = Some("   ".to_owned());
    assert!(matches!(
        engine.create_rule(nan_rule),
        Err(AlertingError::InvalidRule(_))
    ));

    assert!(matches!(
        engine.create_silence(silence("s-bad", None, None, 200, 200)),
        Err(AlertingError::InvalidSilence(_))
    ));
    assert!(matches!(
        engine.create_silence(silence("s-blank", Some("  "), None, 100, 200)),
        Err(AlertingError::InvalidSilence(_))
    ));

    engine
        .create_rule(rule("r-skew", Comparator::Gte, 80.0, 60))
        .unwrap();
    assert!(matches!(
        engine.evaluate_sample(
            &sample("node-01", "cpu_percent", f64::INFINITY, 1_000),
            1_000,
            false
        ),
        Err(AlertingError::InvalidSample(_))
    ));
    assert!(
        engine
            .evaluate_sample(&sample("node-01", "cpu_percent", 90.0, 1_000), 1_000, false)
            .unwrap()
            .is_empty()
    );
    // Clock moving earlier than pending_since must not wrap or fire early.
    assert!(
        engine
            .evaluate_sample(&sample("node-01", "cpu_percent", 90.0, 900), 900, false)
            .unwrap()
            .is_empty()
    );
    assert!(engine.list_incidents(None).is_empty());
}

/// Risk: a device stays on the Dashboard for a rule that was silenced, turned off or deleted.
#[test]
fn a_breach_ends_with_its_rule_and_hides_while_silenced() {
    let mut engine = AlertingEngine::new();
    let hot = rule("cpu-hot", Comparator::Gt, 90.0, 0);
    engine.create_rule(hot.clone()).unwrap();
    let high = sample("nas01", "cpu_percent", 97.0, 1_000);
    engine.evaluate_sample(&high, 1_000, false).unwrap();
    let breaches = engine.breaches("nas01", 1_010);
    assert_eq!(breaches.len(), 1);
    assert_eq!(
        (breaches[0].threshold, breaches[0].since_unix),
        (90.0, 1_000)
    );
    assert!(engine.breaches("nas02", 1_010).is_empty());

    let quiet = silence("s1", Some("cpu-hot"), Some("nas01"), 1_000, 1_100);
    engine.create_silence(quiet).unwrap();
    assert!(engine.breaches("nas01", 1_050).is_empty());
    assert_eq!(engine.breaches("nas01", 1_100).len(), 1);

    engine
        .update_rule(AlertRule {
            enabled: false,
            ..hot
        })
        .unwrap();
    engine.close_orphans(1_200, |_| true);
    assert!(engine.breaches("nas01", 1_200).is_empty());
    let open = engine.list_incidents(Some(IncidentState::Open));
    assert!(open.is_empty(), "{open:?}");
}
