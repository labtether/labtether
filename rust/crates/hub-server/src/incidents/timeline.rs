//! An incident as a client reads it, with one timeline out of its alerts, what people did to it
//! and the audit log of its devices.

use std::collections::HashMap;

use jiff::Timestamp;
use labtether_client_core::incidents::{
    IncidentAlert, IncidentDetails, IncidentEvent, IncidentRecord,
};
use labtether_hub_core::incidents::{Incident, Source};
use labtether_hub_db::unix_now;

use super::Incidents;
use crate::access;
use crate::audit_log::AuditEntry;
use crate::http_util::ApiError;

/// What was done shortly before an incident is often its cause.
const BEFORE: i64 = 30 * 60;
const MAX_EVENTS: usize = 400;
const MAX_AUDIT: usize = 300;

pub(super) fn record(incident: &Incident) -> IncidentRecord {
    let opened = Timestamp::from_second(incident.opened_unix);
    IncidentRecord {
        id: incident.id.clone(),
        title: incident.title.clone(),
        summary: incident.summary.clone(),
        status: incident.status.as_str().to_owned(),
        severity: incident.severity.as_str().to_owned(),
        source: match incident.source {
            Source::Alerts => "alert_auto",
            Source::Person => "manual",
        }
        .to_owned(),
        device_ids: incident.devices.clone(),
        active_alerts: incident.active_alerts(),
        assignee: incident.owner.clone(),
        assigned_to_me: !incident.owner.is_empty() && incident.owner == access::actor(),
        created_by: incident.created_by.clone(),
        opened_unix: incident.opened_unix,
        updated_unix: incident.updated_unix,
        resolved_unix: incident.resolved_unix,
        opened_at: opened.map_or_else(|_| String::new(), |time| time.to_string()),
        revision: incident.revision,
    }
}

impl Incidents {
    /// `with_audit` is whether the reader may see the audit log.
    pub(super) async fn details(
        &self,
        incident: &Incident,
        with_audit: bool,
    ) -> Result<IncidentDetails, ApiError> {
        let mut timeline = own_events(incident);
        if with_audit && !incident.devices.is_empty() {
            let names = self.device_names().await?;
            let entries = self.audit_of(incident, &names).await?;
            // Who watched a recording later is no part of what happened.
            let entries = entries.into_iter();
            let entries = entries.filter(|entry| !entry.action.starts_with("recording."));
            timeline.extend(entries.map(|entry| audit_event(entry, &names)));
        }
        timeline.sort_by_key(|event| event.unix);
        let cut = timeline.len().saturating_sub(MAX_EVENTS);
        timeline.drain(..cut);
        let alerts = incident.alerts.iter().map(|alert| IncidentAlert {
            asset_id: alert.asset_id.clone(),
            asset_name: alert.asset_name.clone(),
            summary: alert.summary.clone(),
            severity: alert.severity.as_str().to_owned(),
            started_unix: alert.started_unix,
            resolved_unix: alert.resolved_unix,
        });
        Ok(IncidentDetails {
            incident: record(incident),
            root_cause: incident.review.root_cause.clone(),
            action_items: incident.review.follow_ups.clone(),
            lessons_learned: incident.review.lessons_learned.clone(),
            alerts: alerts.collect(),
            timeline,
            timeline_cut: cut > 0,
        })
    }

    async fn device_names(&self) -> Result<HashMap<String, String>, ApiError> {
        let assets = self.inner.fleet.store.list_assets().await;
        let assets = assets.map_err(|err| not_read(&err.to_string()))?;
        let names = assets.into_iter().map(|asset| (asset.asset_id, asset.name));
        Ok(names.collect())
    }

    /// What people and schedules did to the devices, newest first. The database holds more than
    /// the audit log keeps in memory.
    async fn audit_of(
        &self,
        incident: &Incident,
        names: &HashMap<String, String>,
    ) -> Result<Vec<AuditEntry>, ApiError> {
        let from = incident.opened_unix - BEFORE;
        let to = incident.resolved_unix.unwrap_or_else(unix_now);
        let devices = &incident.devices;
        let names: Vec<String> = devices
            .iter()
            .filter_map(|id| names.get(id).cloned())
            .collect();
        let Some(pg) = &self.inner.pg else {
            let is_ours = |entry: &AuditEntry| {
                (from..=to).contains(&entry.created_unix)
                    && (devices.contains(&entry.target)
                        || (entry.action.starts_with("container.")
                            && entry
                                .target
                                .split_once(" on ")
                                .is_some_and(|(_, host)| names.iter().any(|name| name == host))))
            };
            let mut entries = self.inner.audit.latest(usize::MAX);
            entries.retain(is_ours);
            entries.truncate(MAX_AUDIT);
            return Ok(entries);
        };
        let rows = pg
            .audit_of_devices(devices, &names, from, to, MAX_AUDIT as i64)
            .await;
        let rows = rows.map_err(|err| not_read(&err.to_string()))?;
        let entry = |row: labtether_hub_db::pg_telemetry_ops::PgAuditChainRow| AuditEntry {
            id: String::new(),
            action: row.action,
            actor: row.actor,
            target: row.target,
            outcome: row.outcome,
            detail: row.detail,
            created_unix: row.created_unix,
        };
        Ok(rows.into_iter().map(entry).collect())
    }
}

fn own_events(incident: &Incident) -> Vec<IncidentEvent> {
    let log = incident.log.iter().map(|entry| IncidentEvent {
        unix: entry.unix,
        kind: entry.kind.as_str().to_owned(),
        actor: entry.actor.clone(),
        text: entry.text.clone(),
        ..IncidentEvent::default()
    });
    let alerts = incident.alerts.iter().flat_map(|alert| {
        let event = |kind: &str, unix: i64| IncidentEvent {
            unix,
            kind: kind.to_owned(),
            text: alert.summary.clone(),
            target: alert.asset_id.clone(),
            target_name: alert.asset_name.clone(),
            ..IncidentEvent::default()
        };
        let ended = alert.resolved_unix;
        [
            Some(event("alert_opened", alert.started_unix)),
            ended.map(|unix| event("alert_resolved", unix)),
        ]
    });
    alerts.flatten().chain(log).collect()
}

fn audit_event(entry: AuditEntry, names: &HashMap<String, String>) -> IncidentEvent {
    IncidentEvent {
        unix: entry.created_unix,
        kind: "audit".to_owned(),
        actor: entry.actor,
        text: entry.detail,
        target_name: names.get(&entry.target).cloned().unwrap_or_default(),
        target: entry.target,
        event: entry.action,
        outcome: entry.outcome,
    }
}

fn not_read(reason: &str) -> ApiError {
    eprintln!("labtether-hub: incident not read: {reason}");
    ApiError::internal("The Hub could not read its database.")
}
