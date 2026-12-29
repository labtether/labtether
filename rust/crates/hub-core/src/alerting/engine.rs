//! In-memory stateful alerting engine for rules, silences, incidents, and notifications.

use std::collections::{BTreeMap, BTreeSet};

use labtether_protocol::canonical_enrollment_asset_id;

use super::validation::{
    normalize_and_validate_rule, normalize_and_validate_sample, normalize_and_validate_silence,
};
use super::{
    AlertRule, AlertSilence, AlertingError, Incident, IncidentNote, IncidentState, MetricSample,
    NotificationEventKind, NotificationIntent,
};

type RuleAssetKey = (String, String);

/// Upper bound on resolved metric incidents retained in memory; oldest resolved
/// incidents (and their notes) are evicted so long-running Hubs do not leak RAM.
const MAX_RESOLVED_INCIDENTS: usize = 1_000;

/// Evaluates metric samples against alert rules while enforcing pending windows,
/// silence windows, maintenance suppression, and transition-only notifications.
#[derive(Debug, Clone)]
pub struct AlertingEngine {
    pub(super) rules: BTreeMap<String, AlertRule>,
    silences: BTreeMap<String, AlertSilence>,
    pub(super) incidents: BTreeMap<String, Incident>,
    pub(super) active_incidents: BTreeMap<RuleAssetKey, String>,
    pub(super) pending_since: BTreeMap<RuleAssetKey, i64>,
    pub(super) notified_incidents: BTreeSet<String>,
    pub(super) notes: BTreeMap<String, Vec<IncidentNote>>,
    next_incident_seq: u64,
    next_note_id: i64,
}

impl Default for AlertingEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AlertingEngine {
    pub fn new() -> Self {
        Self {
            rules: BTreeMap::new(),
            silences: BTreeMap::new(),
            incidents: BTreeMap::new(),
            active_incidents: BTreeMap::new(),
            pending_since: BTreeMap::new(),
            notified_incidents: BTreeSet::new(),
            notes: BTreeMap::new(),
            next_incident_seq: 1,
            next_note_id: 1,
        }
    }

    pub fn create_rule(&mut self, rule: AlertRule) -> Result<AlertRule, AlertingError> {
        let normalized = normalize_and_validate_rule(rule)?;
        if self.rules.contains_key(&normalized.id) {
            return Err(AlertingError::DuplicateRule(normalized.id));
        }
        self.rules.insert(normalized.id.clone(), normalized.clone());
        Ok(normalized)
    }

    pub fn get_rule(&self, rule_id: &str) -> Option<&AlertRule> {
        self.rules.get(rule_id.trim())
    }

    pub fn list_rules(&self) -> Vec<AlertRule> {
        self.rules.values().cloned().collect()
    }

    pub fn update_rule(&mut self, rule: AlertRule) -> Result<AlertRule, AlertingError> {
        let mut normalized = normalize_and_validate_rule(rule)?;
        let Some(existing) = self.rules.get(&normalized.id) else {
            return Err(AlertingError::RuleNotFound(normalized.id));
        };
        let reset_pending = !normalized.enabled
            || existing.metric != normalized.metric
            || existing.comparator != normalized.comparator
            || existing.threshold != normalized.threshold
            || existing.scope_asset_id != normalized.scope_asset_id;
        normalized.created_unix = existing.created_unix;
        if reset_pending {
            self.clear_pending_for_rule(&normalized.id);
            self.close_incidents_of(&normalized.id, normalized.updated_unix);
        }
        self.rules.insert(normalized.id.clone(), normalized.clone());
        Ok(normalized)
    }

    pub fn delete_rule(&mut self, rule_id: &str) -> Result<AlertRule, AlertingError> {
        let key = rule_id.trim();
        let Some(removed) = self.rules.remove(key) else {
            return Err(AlertingError::RuleNotFound(key.to_owned()));
        };
        self.clear_pending_for_rule(&removed.id);
        self.silences
            .retain(|_, silence| silence.rule_id.as_deref() != Some(removed.id.as_str()));
        Ok(removed)
    }

    pub fn create_silence(&mut self, silence: AlertSilence) -> Result<AlertSilence, AlertingError> {
        let normalized = normalize_and_validate_silence(silence)?;
        if self.silences.contains_key(&normalized.id) {
            return Err(AlertingError::DuplicateSilence(normalized.id));
        }
        self.silences
            .insert(normalized.id.clone(), normalized.clone());
        Ok(normalized)
    }

    pub fn get_silence(&self, silence_id: &str) -> Option<&AlertSilence> {
        self.silences.get(silence_id.trim())
    }

    pub fn list_silences(&self) -> Vec<AlertSilence> {
        self.silences.values().cloned().collect()
    }

    pub fn cancel_silence(&mut self, silence_id: &str) -> Result<AlertSilence, AlertingError> {
        let key = silence_id.trim();
        let Some(silence) = self.silences.get_mut(key) else {
            return Err(AlertingError::SilenceNotFound(key.to_owned()));
        };
        silence.cancelled = true;
        Ok(silence.clone())
    }

    pub fn delete_silence(&mut self, silence_id: &str) -> Result<AlertSilence, AlertingError> {
        let key = silence_id.trim();
        self.silences
            .remove(key)
            .ok_or_else(|| AlertingError::SilenceNotFound(key.to_owned()))
    }

    /// Returns `true` when an uncancelled silence matches `(rule_id, asset_id)`
    /// for the half-open window `[starts_unix, ends_unix)`.
    pub fn is_silenced(&self, rule_id: &str, asset_id: &str, now: i64) -> bool {
        let rule_key = rule_id.trim();
        let asset_key = canonical_enrollment_asset_id(asset_id);
        self.silences.values().any(|silence| {
            !silence.cancelled
                && now >= silence.starts_unix
                && now < silence.ends_unix
                && silence
                    .rule_id
                    .as_deref()
                    .is_none_or(|target| target == rule_key)
                && silence
                    .asset_id
                    .as_deref()
                    .is_none_or(|target| target == asset_key)
        })
    }

    /// Evaluates one metric sample against all matching enabled rules using `now`
    /// as the evaluation clock. Emits notifications only on state transitions
    /// that are neither silenced nor suppressed by maintenance.
    pub fn evaluate_sample(
        &mut self,
        sample: &MetricSample,
        now: i64,
        suppressed_by_maintenance: bool,
    ) -> Result<Vec<NotificationIntent>, AlertingError> {
        let (asset_id, metric, value) = normalize_and_validate_sample(sample)?;

        let matching_rules: Vec<AlertRule> = self
            .rules
            .values()
            .filter(|rule| {
                rule.enabled
                    && rule.metric == metric
                    && rule
                        .scope_asset_id
                        .as_deref()
                        .is_none_or(|scope| scope == asset_id)
            })
            .cloned()
            .collect();

        let mut intents = Vec::new();
        for rule in matching_rules {
            if let Some(intent) =
                self.evaluate_rule(&rule, &asset_id, value, now, suppressed_by_maintenance)
            {
                intents.push(intent);
            }
        }
        Ok(intents)
    }

    pub fn acknowledge_incident(
        &mut self,
        incident_id: &str,
        now: i64,
    ) -> Result<Incident, AlertingError> {
        let key = incident_id.trim();
        let Some(incident) = self.incidents.get_mut(key) else {
            return Err(AlertingError::IncidentNotFound(key.to_owned()));
        };
        match incident.state {
            IncidentState::Open => {
                incident.state = IncidentState::Acknowledged;
                incident.acknowledged_unix = Some(now);
                Ok(incident.clone())
            }
            IncidentState::Acknowledged => Ok(incident.clone()),
            IncidentState::Resolved => Err(AlertingError::InvalidTransition {
                from: IncidentState::Resolved,
                to: IncidentState::Acknowledged,
            }),
        }
    }

    pub fn resolve_incident(
        &mut self,
        incident_id: &str,
        now: i64,
    ) -> Result<Incident, AlertingError> {
        let key = incident_id.trim();
        let Some(incident) = self.incidents.get_mut(key) else {
            return Err(AlertingError::IncidentNotFound(key.to_owned()));
        };
        if incident.state == IncidentState::Resolved {
            return Ok(incident.clone());
        }
        incident.state = IncidentState::Resolved;
        incident.resolved_unix = Some(now);
        let rule_asset = (incident.rule_id.clone(), incident.asset_id.clone());
        let resolved_id = incident.id.clone();
        let snapshot = incident.clone();

        if self.active_incidents.get(&rule_asset).map(String::as_str) == Some(resolved_id.as_str())
        {
            self.active_incidents.remove(&rule_asset);
        }
        self.pending_since.remove(&rule_asset);
        self.notified_incidents.remove(&resolved_id);
        self.prune_resolved_incidents();
        Ok(snapshot)
    }

    pub fn add_note(
        &mut self,
        incident_id: &str,
        author: &str,
        body: &str,
        now: i64,
    ) -> Result<IncidentNote, AlertingError> {
        let key = incident_id.trim();
        if !self.incidents.contains_key(key) {
            return Err(AlertingError::IncidentNotFound(key.to_owned()));
        }
        let clean_author = author.trim();
        if clean_author.is_empty() {
            return Err(AlertingError::InvalidNote("missing author".to_owned()));
        }
        let clean_body = body.trim();
        if clean_body.is_empty() {
            return Err(AlertingError::InvalidNote("missing body".to_owned()));
        }
        let note_id = self.next_note_id;
        self.next_note_id = self.next_note_id.saturating_add(1);
        let note = IncidentNote {
            id: note_id,
            incident_id: key.to_owned(),
            author: clean_author.to_owned(),
            body: clean_body.to_owned(),
            created_unix: now,
        };
        self.notes
            .entry(key.to_owned())
            .or_default()
            .push(note.clone());
        Ok(note)
    }

    pub fn get_incident(&self, incident_id: &str) -> Option<&Incident> {
        self.incidents.get(incident_id.trim())
    }

    pub fn list_incidents(&self, state_filter: Option<IncidentState>) -> Vec<Incident> {
        let mut items: Vec<Incident> = self
            .incidents
            .values()
            .filter(|incident| state_filter.is_none_or(|state| incident.state == state))
            .cloned()
            .collect();
        items.sort_by(|a, b| {
            b.opened_unix
                .cmp(&a.opened_unix)
                .then_with(|| a.id.cmp(&b.id))
        });
        items
    }

    pub fn list_notes(&self, incident_id: &str) -> Vec<IncidentNote> {
        self.notes
            .get(incident_id.trim())
            .cloned()
            .unwrap_or_default()
    }

    fn evaluate_rule(
        &mut self,
        rule: &AlertRule,
        asset_id: &str,
        value: f64,
        now: i64,
        suppressed_by_maintenance: bool,
    ) -> Option<NotificationIntent> {
        let key = (rule.id.clone(), asset_id.to_owned());
        let silenced = self.is_silenced(&rule.id, asset_id, now);
        let suppressed = silenced || suppressed_by_maintenance;

        if rule.comparator.matches(value, rule.threshold) {
            if self.active_incidents.contains_key(&key) {
                self.pending_since.remove(&key);
                return None;
            }
            if rule.for_secs > 0 {
                let started = *self.pending_since.entry(key.clone()).or_insert(now);
                let elapsed = if now >= started {
                    now.abs_diff(started)
                } else {
                    0
                };
                if elapsed < rule.for_secs {
                    return None;
                }
            }
            self.pending_since.remove(&key);
            return self.open_incident(rule, asset_id, value, now, silenced, suppressed);
        }

        self.pending_since.remove(&key);
        self.auto_resolve_incident(&key, rule, value, now, suppressed)
    }

    fn open_incident(
        &mut self,
        rule: &AlertRule,
        asset_id: &str,
        value: f64,
        now: i64,
        silenced: bool,
        suppressed: bool,
    ) -> Option<NotificationIntent> {
        let incident_id = self.next_incident_id();
        let title = format!("{} on {asset_id}", rule.name);
        let summary = format!(
            "{} {} {} (observed {value})",
            rule.metric,
            rule.comparator.symbol(),
            rule.threshold
        );
        let incident = Incident {
            id: incident_id.clone(),
            rule_id: rule.id.clone(),
            asset_id: asset_id.to_owned(),
            severity: rule.severity,
            state: IncidentState::Open,
            title: title.clone(),
            summary: summary.clone(),
            opened_unix: now,
            acknowledged_unix: None,
            resolved_unix: None,
            silenced,
        };
        let key = (rule.id.clone(), asset_id.to_owned());
        self.incidents.insert(incident_id.clone(), incident);
        self.active_incidents.insert(key, incident_id.clone());

        if suppressed {
            return None;
        }
        self.notified_incidents.insert(incident_id.clone());
        Some(NotificationIntent {
            incident_id,
            rule_id: rule.id.clone(),
            asset_id: asset_id.to_owned(),
            severity: rule.severity,
            event: NotificationEventKind::Fired,
            title,
            summary,
            occurred_unix: now,
        })
    }

    pub(super) fn next_incident_id(&mut self) -> String {
        let id = format!("inc-{}", self.next_incident_seq);
        self.next_incident_seq = self.next_incident_seq.saturating_add(1);
        id
    }

    fn auto_resolve_incident(
        &mut self,
        key: &RuleAssetKey,
        rule: &AlertRule,
        value: f64,
        now: i64,
        suppressed: bool,
    ) -> Option<NotificationIntent> {
        let incident_id = self.active_incidents.remove(key)?;
        let incident = self.incidents.get_mut(&incident_id)?;
        incident.state = IncidentState::Resolved;
        incident.resolved_unix = Some(now);
        incident.summary = format!(
            "{} cleared (observed {value}, threshold {} {})",
            rule.metric,
            rule.comparator.symbol(),
            rule.threshold
        );
        let was_notified = self.notified_incidents.remove(&incident_id);
        let intent = (!was_notified || suppressed)
            .then_some(())
            .is_none()
            .then(|| NotificationIntent {
                incident_id,
                rule_id: incident.rule_id.clone(),
                asset_id: incident.asset_id.clone(),
                severity: incident.severity,
                event: NotificationEventKind::Resolved,
                title: incident.title.clone(),
                summary: incident.summary.clone(),
                occurred_unix: now,
            });
        self.prune_resolved_incidents();
        intent
    }

    fn prune_resolved_incidents(&mut self) {
        let mut resolved: Vec<(i64, String)> = self
            .incidents
            .values()
            .filter(|inc| inc.state == IncidentState::Resolved)
            .map(|inc| (inc.resolved_unix.unwrap_or(inc.opened_unix), inc.id.clone()))
            .collect();
        if resolved.len() <= MAX_RESOLVED_INCIDENTS {
            return;
        }
        resolved.sort();
        let excess = resolved.len() - MAX_RESOLVED_INCIDENTS;
        for (_, id) in resolved.into_iter().take(excess) {
            self.incidents.remove(&id);
            self.notes.remove(&id);
        }
    }

    fn clear_pending_for_rule(&mut self, rule_id: &str) {
        self.pending_since.retain(|(id, _), _| id != rule_id);
    }
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod retention_tests;
