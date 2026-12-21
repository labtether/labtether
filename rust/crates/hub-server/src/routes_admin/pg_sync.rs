//! PostgreSQL write-through persistence and startup hydration for `AdminApiState`.

use std::collections::BTreeMap;

use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::HEXLOWER;
use labtether_hub_core::alerting::{
    AlertRule as CoreAlertRule, AlertSilence as CoreAlertSilence, AlertingEngine, Comparator,
    Severity,
};
use labtether_hub_db::pg_alerting::{PgAlertRuleRow, PgAlertSilenceRow};
use labtether_hub_db::pg_auth::{PgApiKeyRow, PgUserRow};
use labtether_hub_db::unix_now;

use crate::pg_backing::PgHubRepos;

use super::AdminRecords;
use super::models::{AlertRule, AlertSilence, ApiKeyRecord, AuditEvent, LogEntry, UserRecord};

const SYSTEM_ADMIN_USER_ID: &str = "usr-system-admin";

pub(super) async fn hydrate_admin_records(
    pg: &PgHubRepos,
    records: &mut AdminRecords,
    alerting: Option<&std::sync::RwLock<AlertingEngine>>,
) -> Result<(), String> {
    let users = pg
        .auth
        .list_users()
        .await
        .map_err(|e| format!("hydrate users: {e}"))?;
    records.users = users
        .into_iter()
        .filter(|u| u.id != SYSTEM_ADMIN_USER_ID)
        .map(|u| UserRecord {
            id: u.id,
            username: u.username,
            role: u.role,
            auth_provider: "local".to_owned(),
            created_unix: u.created_unix,
        })
        .collect();

    let keys = pg
        .auth
        .list_api_keys()
        .await
        .map_err(|e| format!("hydrate api keys: {e}"))?;
    records.keys = keys
        .into_iter()
        .filter(|k| !k.revoked)
        .map(|k| ApiKeyRecord {
            id: k.id,
            name: k.name,
            role: "operator".to_owned(),
            scopes: k.scopes,
            allowed_assets: Vec::new(),
            created_unix: k.created_unix,
            expires_unix: k.expires_unix,
            revoked: k.revoked,
        })
        .collect();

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

    let logs = pg
        .telemetry_ops
        .query_logs(None, None, 1_000)
        .await
        .map_err(|e| format!("hydrate logs: {e}"))?;
    records.logs = logs
        .into_iter()
        .rev()
        .map(|l| LogEntry {
            id: format!("log-{}", l.id),
            asset_id: l.asset_id,
            level: l.level,
            source: l.source,
            message: l.message,
            timestamp_unix: l.recorded_unix,
        })
        .collect();

    let audit = pg
        .telemetry_ops
        .list_audit_chain(1_000)
        .await
        .map_err(|e| format!("hydrate audit chain: {e}"))?;
    records.audit = audit
        .into_iter()
        .rev()
        .map(|a| AuditEvent {
            id: format!("audit-{}", a.seq),
            event_type: a.action,
            actor_id: a.actor,
            target: a.target,
            decision: a.outcome,
            summary: a.detail,
            timestamp_unix: a.created_unix,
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

    records.advance_id_past_existing();
    Ok(())
}

pub(super) async fn persist_user(pg: &PgHubRepos, user: &UserRecord) -> Result<(), String> {
    let placeholder_hash = format!("external:{}:{}", user.auth_provider, user.id);
    pg.auth
        .insert_user(&PgUserRow {
            id: user.id.clone(),
            username: user.username.clone(),
            display_name: user.username.clone(),
            role: user.role.clone(),
            password_hash: placeholder_hash,
            disabled: false,
            created_unix: user.created_unix,
            updated_unix: user.created_unix,
        })
        .await
        .map_err(|e| format!("persist user: {e}"))
}

pub(super) async fn persist_api_key(pg: &PgHubRepos, key: &ApiKeyRecord) -> Result<(), String> {
    ensure_system_user(pg, key.created_unix).await?;
    let hash = digest(
        &SHA256,
        format!("admin-key:{}:{}", key.id, key.created_unix).as_bytes(),
    );
    let key_hash = HEXLOWER.encode(hash.as_ref());
    let prefix: String = key_hash.chars().take(8).collect();
    pg.auth
        .insert_api_key(&PgApiKeyRow {
            id: key.id.clone(),
            user_id: SYSTEM_ADMIN_USER_ID.to_owned(),
            name: key.name.clone(),
            key_prefix: prefix,
            key_hash,
            scopes: key.scopes.clone(),
            created_unix: key.created_unix,
            last_used_unix: None,
            expires_unix: key.expires_unix,
            revoked: key.revoked,
        })
        .await
        .map_err(|e| format!("persist api key: {e}"))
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
            for_secs: 0,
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
    let asset_id = silence
        .matchers
        .get("asset_id")
        .cloned()
        .or_else(|| Some(silence.matcher.clone()).filter(|m| !m.is_empty()));
    pg.alerting
        .insert_silence(&PgAlertSilenceRow {
            id: silence.id.clone(),
            asset_id,
            rule_id: None,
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

pub(super) async fn persist_log(pg: &PgHubRepos, entry: &LogEntry) -> Result<(), String> {
    pg.telemetry_ops
        .insert_log_entry(
            &entry.asset_id,
            &entry.source,
            &entry.level,
            &entry.message,
            entry.timestamp_unix,
        )
        .await
        .map(|_| ())
        .map_err(|e| format!("persist log entry: {e}"))
}

pub(super) async fn persist_audit(pg: &PgHubRepos, ev: &AuditEvent) {
    let _ = pg
        .persist_audit_entry(
            &ev.actor_id,
            &ev.event_type,
            &ev.target,
            &ev.decision,
            &ev.summary,
            ev.timestamp_unix,
        )
        .await;
}

async fn ensure_system_user(pg: &PgHubRepos, now_unix: i64) -> Result<(), String> {
    if pg
        .auth
        .get_user_by_id(SYSTEM_ADMIN_USER_ID)
        .await
        .map_err(|e| format!("check system user: {e}"))?
        .is_some()
    {
        return Ok(());
    }
    let _ = pg
        .auth
        .insert_user(&PgUserRow {
            id: SYSTEM_ADMIN_USER_ID.to_owned(),
            username: "system-admin".to_owned(),
            display_name: "System Admin".to_owned(),
            role: "admin".to_owned(),
            password_hash: "system:disabled".to_owned(),
            disabled: true,
            created_unix: now_unix,
            updated_unix: now_unix,
        })
        .await;
    Ok(())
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
        for_secs: 0,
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
