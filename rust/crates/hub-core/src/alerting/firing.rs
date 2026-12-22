//! What the alert rules say about one device now, in words.

use labtether_protocol::canonical_enrollment_asset_id;

use super::{AlertRule, AlertingEngine, Comparator, Severity};

/// The measurements that a rule can watch: its name in a rule, an older name, and the word
/// for it.
pub const MEASUREMENTS: [(&str, &str, &str); 3] = [
    ("cpu_percent", "cpu", "CPU"),
    ("memory_percent", "memory", "Memory"),
    ("disk_percent", "disk", "Disk"),
];

/// What the rules say about a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// No enabled rule applies to the device.
    NoRules,
    /// Every rule that applies is kept, as far as the Hub measured.
    Clear,
    /// A limit is passed, but not for long enough yet.
    Waiting,
    Firing {
        severity: Severity,
        summary: String,
    },
}

/// The word for a measurement, such as "CPU".
pub fn measurement_word(metric: &str) -> Option<&'static str> {
    let known = |(name, older, _): &&(&str, &str, &str)| metric == *name || metric == *older;
    MEASUREMENTS.iter().find(known).map(|(_, _, word)| *word)
}

/// The name of a measurement today, for a rule that may use the older one.
pub(super) fn measurement_name(metric: &str) -> &str {
    let known = MEASUREMENTS.iter().find(|(_, older, _)| metric == *older);
    known.map_or(metric, |(name, _, _)| *name)
}

/// Whether a stored alert text comes from a rule. Every such text starts with a measurement.
pub fn is_rule_summary(summary: &str) -> bool {
    let first = summary.split(' ').next().unwrap_or_default();
    MEASUREMENTS.iter().any(|(_, _, word)| first == *word)
}

impl AlertingEngine {
    /// The most severe rule that fires for a device decides the text.
    pub fn standing(&self, asset_id: &str, now: i64) -> Standing {
        let asset = canonical_enrollment_asset_id(asset_id);
        let applies = |rule: &&AlertRule| {
            let scope = rule.scope_asset_id.as_deref();
            rule.enabled && scope.is_none_or(|scope| scope == asset)
        };
        let mut standing = Standing::NoRules;
        let mut worst: Option<&AlertRule> = None;
        for rule in self.rules.values().filter(applies) {
            let key = (rule.id.clone(), asset.clone());
            if self.active_incidents.contains_key(&key) {
                if !self.is_silenced(&rule.id, &asset, now)
                    && worst.is_none_or(|worst| rule.severity > worst.severity)
                {
                    worst = Some(rule);
                }
            } else if self.pending_since.contains_key(&key) {
                standing = Standing::Waiting;
            }
            if standing == Standing::NoRules {
                standing = Standing::Clear;
            }
        }
        worst.map_or(standing, |rule| Standing::Firing {
            severity: rule.severity,
            summary: summary(rule),
        })
    }

    /// The severity of the rule that an alert text comes from. `None` when no rule says this
    /// any more. It does not depend on what was measured since the Hub started.
    pub fn severity_of_summary(&self, asset_id: &str, text: &str) -> Option<Severity> {
        let asset = canonical_enrollment_asset_id(asset_id);
        let applies = |rule: &&AlertRule| {
            let scope = rule.scope_asset_id.as_deref();
            scope.is_none_or(|scope| scope == asset) && summary(rule) == text
        };
        let rules = self.rules.values().filter(applies);
        rules.map(|rule| rule.severity).max()
    }

    /// How many devices break a rule now.
    pub fn firing_count(&self, rule_id: &str) -> usize {
        let active = self.active_incidents.keys();
        active.filter(|(rule, _)| rule == rule_id).count()
    }

    /// Closes what a rule said before its limit, its measurement or its device changed.
    pub(super) fn close_incidents_of(&mut self, rule_id: &str, now: i64) {
        let open = self.active_incidents.iter();
        let open = open.filter(|((rule, _), _)| rule == rule_id);
        let open: Vec<String> = open.map(|(_, incident)| incident.clone()).collect();
        for incident in open {
            // It is open, so this cannot fail.
            let _ = self.resolve_incident(&incident, now);
        }
    }
}

/// Such as "CPU above 90% for 5 minutes (High CPU)".
fn summary(rule: &AlertRule) -> String {
    let what = measurement_word(&rule.metric).unwrap_or(&rule.metric);
    let limit = match rule.comparator {
        Comparator::Gt => "above",
        Comparator::Gte => "at or above",
        Comparator::Lt => "below",
        Comparator::Lte => "at or below",
        Comparator::Eq => "at",
    };
    let minutes = rule.for_secs.div_ceil(60);
    let time = match minutes {
        0 => String::new(),
        1 => " for 1 minute".to_owned(),
        minutes => format!(" for {minutes} minutes"),
    };
    format!("{what} {limit} {}%{time} ({})", rule.threshold, rule.name)
}

#[cfg(test)]
mod tests {
    use super::super::{AlertRule, AlertingEngine, Comparator, MetricSample, Severity};
    use super::{Standing, is_rule_summary};

    fn rule(id: &str, threshold: f64, for_secs: u64, severity: Severity) -> AlertRule {
        AlertRule {
            id: id.to_owned(),
            name: format!("Limit {threshold}"),
            metric: "cpu_percent".to_owned(),
            comparator: Comparator::Gt,
            threshold,
            for_secs,
            severity,
            scope_asset_id: None,
            enabled: true,
            created_unix: 1,
            updated_unix: 1,
        }
    }

    fn measure(engine: &mut AlertingEngine, value: f64, now: i64) {
        let sample = MetricSample {
            asset_id: "nas01".to_owned(),
            metric: "cpu_percent".to_owned(),
            value,
            timestamp_unix: now,
        };
        engine.evaluate_sample(&sample, now, false).expect("sample");
    }

    /// Risk: a rule fires before its time has passed, hides a worse one, or goes on firing
    /// after somebody raised its limit.
    #[test]
    fn standing_follows_the_time_the_severity_and_the_limit() {
        let mut engine = AlertingEngine::new();
        assert_eq!(engine.standing("nas01", 0), Standing::NoRules);
        let low = rule("rule-1", 50.0, 0, Severity::Info);
        let high = rule("rule-2", 90.0, 120, Severity::Critical);
        engine.create_rule(low.clone()).expect("rule");
        engine.create_rule(high).expect("rule");
        assert_eq!(engine.standing("nas01", 0), Standing::Clear);

        measure(&mut engine, 95.0, 1_000);
        let Standing::Firing { severity, .. } = engine.standing("nas01", 1_000) else {
            panic!("the first limit is passed");
        };
        assert_eq!(severity, Severity::Info);
        measure(&mut engine, 95.0, 1_120);
        let Standing::Firing { severity, summary } = engine.standing("nas01", 1_120) else {
            panic!("both limits are passed");
        };
        assert_eq!(severity, Severity::Critical);
        assert_eq!(summary, "CPU above 90% for 2 minutes (Limit 90)");
        assert!(is_rule_summary(&summary));
        // An open alert keeps its severity while a restarted Hub waits for the limit again.
        assert_eq!(
            engine.severity_of_summary("nas01", &summary),
            Some(Severity::Critical)
        );

        measure(&mut engine, 60.0, 1_130);
        let raised = AlertRule {
            threshold: 70.0,
            ..low
        };
        engine.update_rule(raised).expect("rule");
        assert_eq!(engine.standing("nas01", 1_130), Standing::Clear);
    }
}
