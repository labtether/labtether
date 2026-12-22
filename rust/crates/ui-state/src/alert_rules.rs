//! Alert rules: which measurement of which devices may not pass which limit.

use labtether_client_core::hub_records::NodeMetrics;
use labtether_client_core::record_edits::Percent;

use crate::NodeRecord;

/// What an alert rule watches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Measurement {
    #[default]
    Cpu,
    Memory,
    Disk,
}

impl Measurement {
    pub const ALL: [Self; 3] = [Self::Cpu, Self::Memory, Self::Disk];

    /// `None` for a word this app does not know.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|it| it.slug() == raw)
    }

    /// The Hub's word.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Cpu => "cpu_percent",
            Self::Memory => "memory_percent",
            Self::Disk => "disk_percent",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Disk => "Disk",
        }
    }

    const fn of(self, metrics: &NodeMetrics) -> Option<f64> {
        match self {
            Self::Cpu => metrics.cpu_percent,
            Self::Memory => metrics.memory_percent,
            Self::Disk => metrics.disk_percent,
        }
    }
}

/// On which side of the limit a rule opens an alert.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Compare {
    #[default]
    Above,
    Below,
    /// Only other clients make such a rule.
    Exactly,
}

impl Compare {
    /// The ones that a person can choose.
    pub const CHOICES: [Self; 2] = [Self::Above, Self::Below];

    pub fn parse(raw: &str) -> Self {
        match raw {
            "lt" | "lte" => Self::Below,
            "eq" => Self::Exactly,
            _ => Self::Above,
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Above => "gt",
            Self::Below => "lt",
            Self::Exactly => "eq",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Above => "Above",
            Self::Below => "Below",
            Self::Exactly => "Exactly",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Severity {
    Info,
    #[default]
    Warning,
    Critical,
}

impl Severity {
    pub const ALL: [Self; 3] = [Self::Info, Self::Warning, Self::Critical];

    pub fn parse(raw: &str) -> Self {
        let known = Self::ALL.into_iter().find(|it| it.slug() == raw);
        known.unwrap_or_default()
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Warning => "Warning",
            Self::Critical => "Critical",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlertRuleItem {
    pub id: String,
    pub name: String,
    pub measurement: Measurement,
    pub compare: Compare,
    pub limit: Percent,
    /// How long the limit must be passed.
    pub for_secs: u64,
    pub severity: Severity,
    /// `None` for every device.
    pub asset_id: Option<String>,
    pub enabled: bool,
    /// How many devices break it now.
    pub firing: usize,
    /// Goes back to the Hub with a change.
    pub version: String,
}

impl AlertRuleItem {
    /// "CPU above 90% for 5 min".
    pub fn condition(&self) -> String {
        let (what, side) = (self.measurement.label(), self.compare.label());
        let limit = format!("{what} {} {}%", side.to_lowercase(), self.limit);
        match self.for_secs {
            0 => limit,
            secs => format!("{limit} for {}", duration(secs)),
        }
    }

    /// Whether a device that the rule is for sends this measurement. Without one the rule can
    /// never open an alert.
    pub fn is_measured<'a>(&self, nodes: impl IntoIterator<Item = &'a NodeRecord>) -> bool {
        nodes
            .into_iter()
            .filter(|node| self.asset_id.as_ref().is_none_or(|id| *id == node.asset_id))
            .filter_map(|node| node.metrics.as_ref())
            .any(|metrics| self.measurement.of(metrics).is_some())
    }
}

/// "30 s", "5 min", "24 h". Anything that is no whole number of those stays in seconds.
pub fn duration(secs: u64) -> String {
    match secs {
        _ if secs >= 3_600 && secs.is_multiple_of(3_600) => format!("{} h", secs / 3_600),
        _ if secs >= 60 && secs.is_multiple_of(60) => format!("{} min", secs / 60),
        _ => format!("{secs} s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NodeSummary;

    /// Risk: a rule looks as if it watched a device, although the device never sends the
    /// number, so nobody notices that no alert can come.
    #[test]
    fn a_rule_without_numbers_says_so() {
        let node = |id: &str, disk_percent| {
            let mut node = NodeRecord::from(NodeSummary {
                asset_id: id.to_owned(),
                name: id.to_owned(),
                status: "online".to_owned(),
                platform: String::new(),
                capabilities: Vec::new(),
                last_seen_unix: 1,
            });
            node.metrics = Some(NodeMetrics {
                disk_percent,
                ..NodeMetrics::default()
            });
            node
        };
        let nodes = [node("nas01", Some(40.0)), node("pve01", None)];
        let rule = |measurement, asset_id: Option<&str>| AlertRuleItem {
            measurement,
            asset_id: asset_id.map(str::to_owned),
            for_secs: 300,
            limit: Percent::parse("90").unwrap(),
            ..AlertRuleItem::default()
        };
        assert!(rule(Measurement::Disk, None).is_measured(&nodes));
        assert!(!rule(Measurement::Disk, Some("pve01")).is_measured(&nodes));
        assert!(!rule(Measurement::Cpu, None).is_measured(&nodes));
        let words = rule(Measurement::Disk, None).condition();
        assert_eq!(words, "Disk above 90% for 5 min");
    }
}
