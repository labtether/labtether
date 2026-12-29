//! Sample incidents, session recording metadata, and audit entries for read-only demo mode.

use labtether_client_core::recordings::RecordingRecord;
use labtether_hub_core::incidents::{
    Incident, IncidentStatus, LinkedAlert, LogEntry, LogKind, Review, Severity, Source,
};

use crate::audit_log::AuditEntry;

/// Sample incidents with timeline notes for `GET /api/v2/incidents`.
pub(crate) fn demo_incidents(now: i64) -> Vec<Incident> {
    vec![
        Incident {
            id: "inc-demo-01".to_owned(),
            title: "nas01 pool tank above 85%".to_owned(),
            hub_title: false,
            summary: "Pool tank reached 87% usage after nightly backups.".to_owned(),
            status: IncidentStatus::Investigating,
            severity: Severity::High,
            source: Source::Alerts,
            devices: vec!["nas01".to_owned()],
            owner: "alex".to_owned(),
            created_by: String::new(),
            opened_unix: now - 5_400,
            updated_unix: now - 1_200,
            resolved_unix: None,
            resolved_by: String::new(),
            alerts: vec![LinkedAlert {
                asset_id: "nas01".to_owned(),
                asset_name: "nas01".to_owned(),
                summary: "Disk usage at 87% on pool tank".to_owned(),
                severity: Severity::High,
                started_unix: now - 5_400,
                resolved_unix: None,
            }],
            log: vec![
                LogEntry {
                    unix: now - 5_400,
                    kind: LogKind::Opened,
                    actor: String::new(),
                    text: "Opened from alert on nas01.".to_owned(),
                },
                LogEntry {
                    unix: now - 3_600,
                    kind: LogKind::Taken,
                    actor: "alex".to_owned(),
                    text: String::new(),
                },
                LogEntry {
                    unix: now - 1_200,
                    kind: LogKind::Note,
                    actor: "alex".to_owned(),
                    text: "Pruning old media snapshots to free 420 GB.".to_owned(),
                },
            ],
            review: Review::default(),
            revision: 3,
        },
        Incident {
            id: "inc-demo-02".to_owned(),
            title: "web01 proxy reload timeout".to_owned(),
            hub_title: false,
            summary: "Reverse proxy dropped health check for 90 seconds during TLS reload."
                .to_owned(),
            status: IncidentStatus::Resolved,
            severity: Severity::Medium,
            source: Source::Alerts,
            devices: vec!["web01".to_owned()],
            owner: "alex".to_owned(),
            created_by: String::new(),
            opened_unix: now - 86_400,
            updated_unix: now - 82_800,
            resolved_unix: Some(now - 84_600),
            resolved_by: "alex".to_owned(),
            alerts: vec![LinkedAlert {
                asset_id: "web01".to_owned(),
                asset_name: "web01".to_owned(),
                summary: "HTTPS health check failed on web01".to_owned(),
                severity: Severity::Medium,
                started_unix: now - 86_400,
                resolved_unix: Some(now - 84_600),
            }],
            log: vec![
                LogEntry {
                    unix: now - 86_400,
                    kind: LogKind::Opened,
                    actor: String::new(),
                    text: "Opened from alert on web01.".to_owned(),
                },
                LogEntry {
                    unix: now - 84_600,
                    kind: LogKind::Resolved,
                    actor: "alex".to_owned(),
                    text: "Reload completed and health checks passed.".to_owned(),
                },
            ],
            review: Review {
                root_cause: "Stale upstream socket during nginx reload.".to_owned(),
                follow_ups: vec!["Validate nginx config before reload".to_owned()],
                lessons_learned: "Run nginx -t in the pre-reload hook.".to_owned(),
            },
            revision: 4,
        },
    ]
}

/// Sample session recording metadata for `GET /api/v2/recordings`.
pub(crate) fn demo_recordings(now: i64) -> Vec<RecordingRecord> {
    vec![
        RecordingRecord {
            id: "rec-demo-01".to_owned(),
            kind: "terminal".to_owned(),
            asset_id: "docker01".to_owned(),
            asset_name: "docker01".to_owned(),
            actor: "alex".to_owned(),
            started_unix: now - 7_200,
            duration_ms: 142_000,
            bytes: 38_420,
            end: "closed".to_owned(),
        },
        RecordingRecord {
            id: "rec-demo-02".to_owned(),
            kind: "remote_view".to_owned(),
            asset_id: "pve01".to_owned(),
            asset_name: "pve01".to_owned(),
            actor: "alex".to_owned(),
            started_unix: now - 43_200,
            duration_ms: 215_000,
            bytes: 1_240_500,
            end: "closed".to_owned(),
        },
    ]
}

/// Sample audit entries for `GET /api/v2/audit` and `GET /api/v2/audit/events`.
pub(crate) fn demo_audit_entries(now: i64) -> Vec<AuditEntry> {
    vec![
        AuditEntry {
            id: "audit-demo-1".to_owned(),
            action: "auth.login".to_owned(),
            actor: "alex".to_owned(),
            target: String::new(),
            outcome: "allowed".to_owned(),
            detail: "Signed in with password".to_owned(),
            created_unix: now - 14_400,
        },
        AuditEntry {
            id: "audit-demo-2".to_owned(),
            action: "alert.rule.created".to_owned(),
            actor: "alex".to_owned(),
            target: "rule-demo-2".to_owned(),
            outcome: "applied".to_owned(),
            detail: "Disk almost full".to_owned(),
            created_unix: now - 10_800,
        },
        AuditEntry {
            id: "audit-demo-3".to_owned(),
            action: "schedule.run".to_owned(),
            actor: "system".to_owned(),
            target: "sch-demo-1".to_owned(),
            outcome: "succeeded".to_owned(),
            detail: "Nightly ZFS health check".to_owned(),
            created_unix: now - 7_200,
        },
        AuditEntry {
            id: "audit-demo-4".to_owned(),
            action: "incident.note".to_owned(),
            actor: "alex".to_owned(),
            target: "inc-demo-01".to_owned(),
            outcome: "applied".to_owned(),
            detail: "Pruning old media snapshots to free 420 GB.".to_owned(),
            created_unix: now - 1_200,
        },
    ]
}
