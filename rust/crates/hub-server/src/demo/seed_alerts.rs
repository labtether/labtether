//! Sample alerts, alert rules, alert silences, and logs for read-only demo mode.

use std::collections::BTreeMap;
use std::sync::PoisonError;

use labtether_hub_core::alerting::{AlertRule as CoreAlertRule, Comparator, Severity};
use labtether_hub_db::StoredAlert;

use crate::AppState;
use crate::routes_admin::{AlertRule, AlertSilence, LogEntry};

pub(super) async fn seed_alerts_rules_logs(state: &AppState, now: i64) -> Result<(), String> {
    let alerts = [
        StoredAlert {
            asset_id: "nas01".to_owned(),
            asset_name: "nas01".to_owned(),
            summary: "Disk usage at 87% on pool tank".to_owned(),
            active: true,
            acknowledged: false,
            updated_unix: now - 1_200,
            started_unix: Some(now - 5_400),
            acknowledged_unix: None,
            resolved_unix: None,
        },
        StoredAlert {
            asset_id: "media01".to_owned(),
            asset_name: "media01".to_owned(),
            summary: "CPU usage above 85% during transcode".to_owned(),
            active: true,
            acknowledged: true,
            updated_unix: now - 900,
            started_unix: Some(now - 2_400),
            acknowledged_unix: Some(now - 900),
            resolved_unix: None,
        },
        StoredAlert {
            asset_id: "web01".to_owned(),
            asset_name: "web01".to_owned(),
            summary: "HTTPS health check recovered".to_owned(),
            active: false,
            acknowledged: false,
            updated_unix: now - 84_600,
            started_unix: Some(now - 86_400),
            acknowledged_unix: None,
            resolved_unix: Some(now - 84_600),
        },
    ];
    for alert in alerts {
        state
            .store()
            .upsert_alert(alert)
            .await
            .map_err(|e| e.to_string())?;
    }

    let rules = vec![
        AlertRule {
            id: "rule-demo-1".to_owned(),
            name: "High CPU usage".to_owned(),
            status: "enabled".to_owned(),
            kind: "metric".to_owned(),
            metric: "cpu_percent".to_owned(),
            comparator: "gt".to_owned(),
            threshold: 85.0,
            for_secs: 300,
            severity: "warning".to_owned(),
            asset_id: None,
            target_scope: "all".to_owned(),
            enabled: true,
            created_unix: now - 86_400 * 14,
            updated_unix: now - 86_400 * 2,
        },
        AlertRule {
            id: "rule-demo-2".to_owned(),
            name: "Disk almost full".to_owned(),
            status: "enabled".to_owned(),
            kind: "metric".to_owned(),
            metric: "disk_percent".to_owned(),
            comparator: "gte".to_owned(),
            threshold: 85.0,
            for_secs: 600,
            severity: "critical".to_owned(),
            asset_id: None,
            target_scope: "all".to_owned(),
            enabled: true,
            created_unix: now - 86_400 * 14,
            updated_unix: now - 86_400 * 2,
        },
        AlertRule {
            id: "rule-demo-3".to_owned(),
            name: "High memory pressure".to_owned(),
            status: "enabled".to_owned(),
            kind: "metric".to_owned(),
            metric: "memory_percent".to_owned(),
            comparator: "gt".to_owned(),
            threshold: 90.0,
            for_secs: 300,
            severity: "warning".to_owned(),
            asset_id: None,
            target_scope: "all".to_owned(),
            enabled: true,
            created_unix: now - 86_400 * 10,
            updated_unix: now - 86_400,
        },
    ];
    {
        let mut engine = state
            .alerting()
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        for rule in &rules {
            let _ = engine.create_rule(CoreAlertRule {
                id: rule.id.clone(),
                name: rule.name.clone(),
                metric: rule.metric.clone(),
                comparator: if rule.comparator == "gte" {
                    Comparator::Gte
                } else {
                    Comparator::Gt
                },
                threshold: rule.threshold,
                for_secs: rule.for_secs,
                severity: if rule.severity == "critical" {
                    Severity::Critical
                } else {
                    Severity::Warning
                },
                scope_asset_id: None,
                enabled: true,
                created_unix: rule.created_unix,
                updated_unix: rule.updated_unix,
            });
        }
    }

    let silences = vec![AlertSilence {
        id: "sil-demo-1".to_owned(),
        matcher: "asset_id=nas01".to_owned(),
        matchers: BTreeMap::from([("asset_id".to_owned(), "nas01".to_owned())]),
        reason: "Weekly ZFS scrub window".to_owned(),
        created_by: "alex".to_owned(),
        starts_unix: now + 21_600,
        ends_unix: now + 28_800,
        created_unix: now - 3_600,
    }];

    let logs = vec![
        LogEntry {
            id: "log-demo-1".to_owned(),
            asset_id: "nas01".to_owned(),
            level: "warn".to_owned(),
            source: "zfs-zed".to_owned(),
            message: "Pool tank usage reached 87% (13.9 TB / 16.0 TB)".to_owned(),
            timestamp_unix: now - 1_200,
        },
        LogEntry {
            id: "log-demo-2".to_owned(),
            asset_id: "pve01".to_owned(),
            level: "info".to_owned(),
            source: "pvedaemon".to_owned(),
            message: "Scheduled snapshot backup finished for VM 101 (app-vm01)".to_owned(),
            timestamp_unix: now - 2_400,
        },
        LogEntry {
            id: "log-demo-3".to_owned(),
            asset_id: "docker01".to_owned(),
            level: "info".to_owned(),
            source: "dockerd".to_owned(),
            message: "Container grafana healthy after configuration reload".to_owned(),
            timestamp_unix: now - 3_100,
        },
        LogEntry {
            id: "log-demo-4".to_owned(),
            asset_id: "web01".to_owned(),
            level: "info".to_owned(),
            source: "nginx".to_owned(),
            message: "TLS 1.3 handshake metrics nominal; 0 upstream errors".to_owned(),
            timestamp_unix: now - 4_200,
        },
        LogEntry {
            id: "log-demo-5".to_owned(),
            asset_id: "media01".to_owned(),
            level: "warn".to_owned(),
            source: "jellyfin".to_owned(),
            message: "Hardware transcode session active (CPU load 48%)".to_owned(),
            timestamp_unix: now - 900,
        },
        LogEntry {
            id: "log-demo-6".to_owned(),
            asset_id: "pi01".to_owned(),
            level: "info".to_owned(),
            source: "pihole-FTL".to_owned(),
            message: "DNS cache hit rate 41.2% over the last hour".to_owned(),
            timestamp_unix: now - 600,
        },
    ];
    state.admin().seed_demo_records(rules, silences, logs);
    Ok(())
}
