use super::*;
use crate::alerting::{Comparator, Severity};

/// Risk: resolved metric incidents and notes grow forever in RAM on long-running Hubs.
#[test]
fn resolved_incidents_are_bounded_while_open_incidents_stay() {
    let mut engine = AlertingEngine::new();
    engine
        .create_rule(AlertRule {
            id: "cpu".into(),
            name: "High CPU".into(),
            metric: "cpu_percent".into(),
            comparator: Comparator::Gt,
            threshold: 80.0,
            for_secs: 0,
            severity: Severity::Warning,
            scope_asset_id: None,
            enabled: true,
            created_unix: 1,
            updated_unix: 1,
        })
        .unwrap();
    let total = MAX_RESOLVED_INCIDENTS + 25;
    for i in 0..total {
        let t = i as i64 * 10;
        let high = MetricSample {
            asset_id: "nas01".into(),
            metric: "cpu_percent".into(),
            value: 95.0,
            timestamp_unix: t,
        };
        let fired = engine.evaluate_sample(&high, t, false).unwrap();
        let _ = engine.add_note(&fired[0].incident_id, "ops", "checked", t);
        let ok = MetricSample {
            value: 20.0,
            timestamp_unix: t + 1,
            ..high
        };
        engine.evaluate_sample(&ok, t + 1, false).unwrap();
    }
    // Open one more incident and ensure it is never evicted.
    let open_sample = MetricSample {
        asset_id: "nas02".into(),
        metric: "cpu_percent".into(),
        value: 99.0,
        timestamp_unix: 999_999,
    };
    engine
        .evaluate_sample(&open_sample, 999_999, false)
        .unwrap();
    assert_eq!(
        engine.list_incidents(Some(IncidentState::Resolved)).len(),
        MAX_RESOLVED_INCIDENTS
    );
    assert_eq!(engine.list_incidents(Some(IncidentState::Open)).len(), 1);
    assert!(engine.get_incident("inc-1").is_none());
    assert!(engine.list_notes("inc-1").is_empty());
}
