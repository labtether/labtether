//! Which alerts a phone wants, by the settings in the iPhone app.

use serde::{Deserialize, Serialize};

use super::{Item, Topic};
use crate::alerting::Severity;

/// What the app calls "Push category".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushCategory {
    #[default]
    CriticalOnly,
    AllAlerts,
    AlertsAndIncidents,
}

/// The notification settings of one phone, with the names and defaults of the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhonePreferences {
    pub notify_critical_alerts: bool,
    pub notify_node_offline: bool,
    pub notify_service_down: bool,
    pub push_category: PushCategory,
    pub minimum_severity: Severity,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start_minutes: u16,
    pub quiet_hours_end_minutes: u16,
}

impl Default for PhonePreferences {
    fn default() -> Self {
        Self {
            notify_critical_alerts: true,
            notify_node_offline: true,
            notify_service_down: true,
            push_category: PushCategory::CriticalOnly,
            minimum_severity: Severity::Warning,
            quiet_hours_enabled: false,
            quiet_hours_start_minutes: 0,
            quiet_hours_end_minutes: 0,
        }
    }
}

impl PhonePreferences {
    /// Whether the phone wants to hear about `item`. `minutes` is the time of day where the
    /// phone is, or `None` when nobody knows, and then its quiet hours do not count.
    pub fn wants(&self, item: &Item, minutes: Option<u16>) -> bool {
        let is_critical = item.severity == Severity::Critical;
        if item.severity < self.minimum_severity
            || (self.push_category == PushCategory::CriticalOnly && !is_critical)
            || (!is_critical && minutes.is_some_and(|minutes| self.is_quiet_at(minutes)))
        {
            return false;
        }
        match item.topic {
            Topic::Offline => self.notify_node_offline,
            Topic::Status | Topic::Other => !is_critical || self.notify_critical_alerts,
        }
    }

    fn is_quiet_at(&self, minutes: u16) -> bool {
        let (start, end) = (self.quiet_hours_start_minutes, self.quiet_hours_end_minutes);
        if !self.quiet_hours_enabled || start == end {
            false
        } else if start < end {
            (start..end).contains(&minutes)
        } else {
            // Past midnight.
            minutes >= start || minutes < end
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Phase;
    use super::*;

    /// Risk: a phone rings at night for a warning, or stays silent at night when a device is
    /// gone.
    #[test]
    fn quiet_hours_past_midnight_hold_warnings_and_let_critical_alerts_through() {
        let item = |severity, topic| Item {
            asset_id: "nas01".into(),
            name: "nas01".into(),
            topic,
            summary: String::new(),
            severity,
            phase: Phase::Started,
            since_unix: None,
            until_unix: None,
            queued_unix: 0,
            follows: false,
        };
        let warning = item(Severity::Warning, Topic::Status);
        let offline = item(Severity::Critical, Topic::Offline);
        // The app's own defaults: only what is critical.
        let phone = PhonePreferences::default();
        assert!(phone.wants(&offline, None) && !phone.wants(&warning, None));

        let phone = PhonePreferences {
            push_category: PushCategory::AllAlerts,
            quiet_hours_enabled: true,
            quiet_hours_start_minutes: 22 * 60,
            quiet_hours_end_minutes: 7 * 60,
            ..phone
        };
        for (minutes, rings) in [(23 * 60, false), (60, false), (7 * 60, true), (1200, true)] {
            assert_eq!(phone.wants(&warning, Some(minutes)), rings, "{minutes}");
            assert!(phone.wants(&offline, Some(minutes)));
        }
    }
}
