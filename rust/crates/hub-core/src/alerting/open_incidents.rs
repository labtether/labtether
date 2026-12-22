//! What breaks a rule now, and closing incidents that no measurement can close any more.

use super::firing::measurement_name;
use super::{AlertingEngine, Comparator, IncidentState, Severity};

/// Closed incidents kept in memory. The oldest go first.
const MAX_CLOSED_INCIDENTS: usize = 1_000;

/// A measurement of a device that breaks a rule now.
#[derive(Debug, Clone, PartialEq)]
pub struct Breach {
    /// The rule's own name.
    pub rule: String,
    pub metric: String,
    pub comparator: Comparator,
    pub threshold: f64,
    pub severity: Severity,
    pub since_unix: i64,
}

impl AlertingEngine {
    /// The rules `asset_id` breaks now, worst first, without the silenced ones.
    pub fn breaches(&self, asset_id: &str, now: i64) -> Vec<Breach> {
        let open = self
            .active_incidents
            .iter()
            .filter(|((_, asset), _)| asset == asset_id);
        let mut breaches: Vec<Breach> = open
            .filter_map(|((rule_id, _), incident_id)| {
                let rule = self.rules.get(rule_id).filter(|rule| rule.enabled)?;
                let incident = self.incidents.get(incident_id)?;
                (!self.is_silenced(rule_id, asset_id, now)).then(|| Breach {
                    rule: rule.name.clone(),
                    metric: measurement_name(&rule.metric).to_owned(),
                    comparator: rule.comparator,
                    threshold: rule.threshold,
                    severity: rule.severity,
                    since_unix: incident.opened_unix,
                })
            })
            .collect();
        breaches.sort_by_key(|breach| (std::cmp::Reverse(breach.severity), breach.since_unix));
        breaches
    }

    /// Closes the incidents whose rule is gone, off or about another device, and those of a
    /// device that is gone: no measurement can close them. Forgets the oldest closed ones.
    pub fn close_orphans(&mut self, now: i64, is_known: impl Fn(&str) -> bool) {
        let rules = &self.rules;
        let (kept, orphans) = std::mem::take(&mut self.active_incidents)
            .into_iter()
            .partition(|((rule_id, asset_id), _)| {
                let watches = rules.get(rule_id).is_some_and(|rule| {
                    let scope = rule.scope_asset_id.as_deref();
                    rule.enabled && scope.is_none_or(|scope| scope == asset_id)
                });
                watches && is_known(asset_id)
            });
        self.active_incidents = kept;
        for incident_id in orphans.into_values() {
            self.notified_incidents.remove(&incident_id);
            if let Some(incident) = self.incidents.get_mut(&incident_id) {
                incident.state = IncidentState::Resolved;
                incident.resolved_unix = Some(now);
            }
        }
        self.forget_oldest_closed();
    }

    fn forget_oldest_closed(&mut self) {
        let closed = self
            .incidents
            .values()
            .filter(|incident| incident.state == IncidentState::Resolved);
        let mut closed: Vec<(Option<i64>, String)> = closed
            .map(|incident| (incident.resolved_unix, incident.id.clone()))
            .collect();
        let Some(extra @ 1..) = closed.len().checked_sub(MAX_CLOSED_INCIDENTS) else {
            return;
        };
        closed.sort_unstable();
        for (_, incident_id) in closed.drain(..extra) {
            self.incidents.remove(&incident_id);
            self.notes.remove(&incident_id);
        }
    }
}
