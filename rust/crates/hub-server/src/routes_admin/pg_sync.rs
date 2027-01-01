//! PostgreSQL write-through persistence and startup hydration for `AdminApiState`.

use std::collections::{BTreeMap, VecDeque};

use labtether_hub_core::alerting::{
    AlertRule as CoreAlertRule, AlertSilence as CoreAlertSilence, AlertingEngine, Comparator,
    Severity,
};
use labtether_hub_db::pg_alerting::{PgAlertRuleRow, PgAlertSilenceRow};
use labtether_hub_db::pg_telemetry_ops::PgLogEntryRow;
use labtether_hub_db::{StoredAsset, unix_now};

use crate::pg_backing::PgHubRepos;

use super::models::{AlertRule, AlertSilence, LogEntry};
use super::{AdminRecords, MAX_RECORDS};

const NEWEST_LOGS: i64 = 1_000;
const NEWEST_LOGS_PER_DEVICE: i64 = 200;

pub(super) async fn hydrate_admin_records(
    pg: &PgHubRepos,
    records: &mut AdminRecords,
    alerting: Option<&std::sync::RwLock<AlertingEngine>>,
) -> Result<(), String> {
    let rules = pg
        .alerting
        .list_rules()
        .await
        .map_err(|e| format!("hydrate alert rules: {e}"))?;
    records.rules = rules
        .into_iter()
        .map(|r| {
            let status = if r.enabled { "enabled" } else { "disabled" }.to_owned();
            let target_scope = r
                .scope_asset_id
                .clone()
                .unwrap_or_else(|| "fleet".to_owned());
            AlertRule {
                id: r.id,
                name: r.name,
                status,
                kind: r.metric.clone(),
                metric: r.metric,
                comparator: r.comparator,
                threshold: r.threshold,
                for_secs: u64::try_from(r.for_secs).unwrap_or(0),
                severity: r.severity,
                asset_id: r.scope_asset_id,
                target_scope,
                enabled: r.enabled,
                created_unix: r.created_unix,
                updated_unix: r.updated_unix,
            }
        })
        .collect();

    let silences = pg
        .alerting
        .list_active_silences(unix_now())
        .await
        .map_err(|e| format!("hydrate alert silences: {e}"))?;
    records.silences = silences
        .into_iter()
        .map(|s| {
            let matcher = s
                .asset_id
                .clone()
                .or_else(|| s.rule_id.clone())
                .unwrap_or_else(|| "all".to_owned());
            let mut matchers = BTreeMap::new();
            if let Some(asset) = &s.asset_id {
                matchers.insert("asset_id".to_owned(), asset.clone());
            }
            if let Some(rule) = &s.rule_id {
                matchers.insert("rule_id".to_owned(), rule.clone());
            }
            AlertSilence {
                id: s.id,
                matcher,
                matchers,
                reason: s.reason,
                created_by: s.created_by,
                starts_unix: s.starts_unix,
                ends_unix: s.ends_unix,
                created_unix: s.starts_unix,
            }
        })
        .collect();

    if let Some(engine_lock) = alerting
        && let Ok(mut engine) = engine_lock.write()
    {
        for rule in &records.rules {
            let _ = engine.create_rule(to_core_rule(rule));
        }
        for silence in &records.silences {
            let _ = engine.create_silence(to_core_silence(silence));
        }
    }

    Ok(())
}

/// The newest lines of all devices, and those of each device, which a busy one may have pushed out
/// of the first. Oldest first.
pub(super) async fn newest_logs(
    pg: &PgHubRepos,
    devices: &[StoredAsset],
) -> Result<VecDeque<LogEntry>, String> {
    let all = [(None, NEWEST_LOGS)].into_iter();
    let each = devices
        .iter()
        .map(|device| (Some(device.asset_id.as_str()), NEWEST_LOGS_PER_DEVICE));
    let mut lines = BTreeMap::new();
    for (device, limit) in all.chain(each) {
        let found = pg.telemetry_ops.query_logs(device, None, limit).await;
        for line in found.map_err(|e| format!("hydrate logs: {e}"))? {
            lines.insert((line.recorded_unix, line.id), line);
        }
    }
    let skip = lines.len().saturating_sub(MAX_RECORDS);
    Ok(lines
        .into_values()
        .skip(skip)
        .map(|l| LogEntry {
            id: format!("log-{}", l.id),
            asset_id: l.asset_id,
            level: l.level,
            source: l.source,
            message: l.message,
            timestamp_unix: l.recorded_unix,
        })
        .collect())
}

pub(super) async fn persist_rule(pg: &PgHubRepos, rule: &AlertRule) -> Result<(), String> {
    let comparator = match rule.comparator.as_str() {
        "gt" | "gte" | "lt" | "lte" | "eq" => rule.comparator.as_str(),
        _ => "gt",
    };
    pg.alerting
        .upsert_rule(&PgAlertRuleRow {
            id: rule.id.clone(),
            name: rule.name.clone(),
            metric: rule.metric.clone(),
            comparator: comparator.to_owned(),
            threshold: rule.threshold,
            for_secs: i64::try_from(rule.for_secs).unwrap_or(i64::MAX),
            severity: rule.severity.clone(),
            scope_asset_id: rule.asset_id.clone(),
            enabled: rule.enabled,
            created_unix: rule.created_unix,
            updated_unix: rule.updated_unix,
        })
        .await
        .map(|_| ())
        .map_err(|e| format!("persist alert rule: {e}"))
}

pub(super) async fn persist_silence(pg: &PgHubRepos, silence: &AlertSilence) -> Result<(), String> {
    pg.alerting
        .insert_silence(&PgAlertSilenceRow {
            id: silence.id.clone(),
            asset_id: silence.matchers.get("asset_id").cloned(),
            rule_id: silence.matchers.get("rule_id").cloned(),
            reason: silence.reason.clone(),
            starts_unix: silence.starts_unix,
            ends_unix: silence.ends_unix,
            created_by: silence.created_by.clone(),
            cancelled: false,
        })
        .await
        .map(|_| ())
        .map_err(|e| format!("persist alert silence: {e}"))
}

pub(super) async fn persist_logs(pg: &PgHubRepos, lines: &[LogEntry]) -> Result<(), String> {
    let rows: Vec<PgLogEntryRow> = lines
        .iter()
        .map(|line| PgLogEntryRow {
            id: 0,
            asset_id: line.asset_id.clone(),
            source: line.source.clone(),
            level: line.level.clone(),
            message: line.message.clone(),
            recorded_unix: line.timestamp_unix,
        })
        .collect();
    pg.telemetry_ops
        .insert_log_entries(&rows)
        .await
        .map_err(|e| format!("persist log entry: {e}"))
}

pub(super) fn to_core_rule(rule: &AlertRule) -> CoreAlertRule {
    let comparator = match rule.comparator.as_str() {
        "gte" => Comparator::Gte,
        "lt" => Comparator::Lt,
        "lte" => Comparator::Lte,
        "eq" => Comparator::Eq,
        _ => Comparator::Gt,
    };
    let severity = match rule.severity.as_str() {
        "info" => Severity::Info,
        "critical" => Severity::Critical,
        _ => Severity::Warning,
    };
    CoreAlertRule {
        id: rule.id.clone(),
        name: rule.name.clone(),
        metric: rule.metric.clone(),
        comparator,
        threshold: rule.threshold,
        for_secs: rule.for_secs,
        severity,
        scope_asset_id: rule.asset_id.clone(),
        enabled: rule.enabled,
        created_unix: rule.created_unix,
        updated_unix: rule.updated_unix,
    }
}

pub(super) fn to_core_silence(silence: &AlertSilence) -> CoreAlertSilence {
    CoreAlertSilence {
        id: silence.id.clone(),
        asset_id: silence.matchers.get("asset_id").cloned(),
        rule_id: silence.matchers.get("rule_id").cloned(),
        reason: silence.reason.clone(),
        starts_unix: silence.starts_unix,
        ends_unix: silence.ends_unix,
        created_by: silence.created_by.clone(),
        cancelled: false,
    }
}
