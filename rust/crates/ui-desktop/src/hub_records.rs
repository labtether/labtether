//! Turns what a person can add and change on the Hub into the rows the pages show: services,
//! saved actions, schedules, webhooks, health checks and alert rules.
//!
//! What the Hub does not send stays `None`. Nothing is guessed here.

use labtether_client_core::fleet_records::{ActionRecord, ScheduleRecord};
use labtether_client_core::hub_records::{HealthCheckRecord, WebServiceRecord, WebhookRecord};
use labtether_client_core::record_edits::AlertRuleRecord;
use labtether_ui_state::{
    ActionItem, AlertRuleItem, Compare, DeliveryItem, HealthCheckItem, HealthStatus, Measurement,
    RunStatus, ScheduleItem, ServiceItem, Severity, WebhookItem,
};

use crate::hub_map::{Names, filled, moment, words};

pub(crate) fn service(record: WebServiceRecord, names: &Names) -> ServiceItem {
    let dto = record.summary;
    // A Hub from before health checks of services sends only what a client stored.
    let status = filled(Some(&record.state)).unwrap_or(&dto.status);
    ServiceItem {
        url: filled(dto.url.as_deref()).map(str::to_owned),
        status: HealthStatus::parse(status),
        host_name: names.device(&dto.host_asset_id),
        host_id: dto.host_asset_id,
        id: dto.id,
        name: dto.name,
        category: dto.category,
        checked_unix: moment(record.checked_unix),
        version: record.version,
    }
}

pub(crate) fn action(dto: ActionRecord, names: &Names) -> ActionItem {
    ActionItem {
        targets: names.targets(&dto.targets),
        id: dto.id,
        name: dto.name,
        description: dto.description,
        steps: dto.steps,
        step_count: dto.step_count,
        last_run_unix: moment(dto.last_run_unix),
        last_run_status: dto.last_run_status.as_deref().and_then(RunStatus::parse),
        last_error: words(dto.last_run_error),
        version: dto.version,
    }
}

pub(crate) fn schedule(dto: ScheduleRecord, names: &Names) -> ScheduleItem {
    let action_id = words(dto.action_id);
    let action = action_id.as_deref().and_then(|id| names.action(id));
    ScheduleItem {
        targets: names.targets(&dto.targets),
        target_ids: dto.targets,
        job: action.cloned().or_else(|| words(Some(dto.command.clone()))),
        action_id,
        command: dto.command,
        id: dto.id,
        name: dto.name,
        cron: dto.cron_expr.trim().to_owned(),
        enabled: dto.enabled,
        next_run_unix: moment(dto.next_run_unix).filter(|_| dto.enabled),
        last_run_unix: moment(dto.last_run_unix),
        last_run_status: dto.last_run_status.as_deref().and_then(RunStatus::parse),
        last_error: words(dto.last_error),
        version: dto.version,
    }
}

pub(crate) fn webhook(record: WebhookRecord) -> WebhookItem {
    let dto = record.summary;
    WebhookItem {
        id: dto.id,
        name: dto.name,
        url: dto.url,
        events: dto.events,
        enabled: dto.enabled,
        last_delivery: record.last_delivery.map(|delivery| DeliveryItem {
            ok: delivery.ok,
            error: words(delivery.error),
            sent_unix: delivery.sent_unix,
        }),
        version: record.version,
    }
}

pub(crate) fn health_check(record: HealthCheckRecord) -> HealthCheckItem {
    let dto = record.summary;
    let status = filled(Some(&record.state)).or(filled(dto.last_status.as_deref()));
    HealthCheckItem {
        status: if dto.enabled {
            HealthStatus::parse(status.unwrap_or_default())
        } else {
            HealthStatus::Off
        },
        id: dto.id,
        name: dto.name,
        target: dto.target,
        is_tcp: dto.check_type == "tcp",
        interval_seconds: dto.interval_seconds,
        enabled: dto.enabled,
        last_checked_unix: moment(dto.last_run_unix),
        latency_ms: record.last_latency_ms,
        last_error: words(record.last_error),
        version: record.version,
    }
}

/// `None` for a rule about something that this app does not know.
pub(crate) fn alert_rule(dto: AlertRuleRecord) -> Option<AlertRuleItem> {
    Some(AlertRuleItem {
        measurement: Measurement::parse(&dto.metric)?,
        compare: Compare::parse(&dto.comparator),
        severity: Severity::parse(&dto.severity),
        id: dto.id,
        name: dto.name,
        limit: dto.threshold,
        for_secs: dto.for_secs,
        asset_id: words(dto.asset_id),
        enabled: dto.enabled,
        firing: dto.firing,
        version: dto.version,
    })
}

#[cfg(test)]
mod tests {
    use labtether_client_core::endpoints::HealthCheckSummary;

    use super::*;

    /// Risk: a check that is off is shown as an outage, or one that never ran as a result.
    #[test]
    fn a_check_without_a_result_shows_none() {
        let check = |enabled, state: &str| {
            health_check(HealthCheckRecord {
                summary: HealthCheckSummary {
                    id: "h".into(),
                    name: "Router".into(),
                    check_type: "http".into(),
                    target: "192.0.2.1".into(),
                    interval_seconds: 60,
                    enabled,
                    last_status: None,
                    last_run_unix: Some(0),
                },
                state: state.into(),
                last_latency_ms: None,
                last_error: Some("  ".into()),
                version: String::new(),
            })
        };
        assert_eq!(check(true, "").status, HealthStatus::Unknown);
        assert_eq!(check(false, "down").status, HealthStatus::Off);
        assert_eq!(check(true, "down").status, HealthStatus::Down);
        let up = check(true, "up");
        assert_eq!((up.last_checked_unix, up.last_error), (None, None));
    }

    /// Risk: a schedule shows an internal ID instead of what it runs and where.
    #[test]
    fn a_schedule_names_its_action_its_devices_and_its_groups() {
        let item = schedule(
            ScheduleRecord {
                id: "s".into(),
                name: "Nightly".into(),
                cron_expr: "0 3 * * *".into(),
                command: "ignored".into(),
                action_id: Some("a1".into()),
                targets: vec!["n1".into(), "g1".into(), "gone".into()],
                enabled: false,
                next_run_unix: Some(50),
                last_run_unix: None,
                last_run_status: None,
                last_error: None,
                version: "v1".into(),
            },
            &Names::for_tests(),
        );
        assert_eq!(item.job.as_deref(), Some("Restart Plex"));
        assert_eq!(item.targets, ["nas01", "Storage", "gone"]);
        assert_eq!(item.next_run_unix, None);
    }
}
