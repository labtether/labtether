//! Measurements of a device in words: "42%", "1.2 MiB/s", "CPU above 90% since 21:12".

use labtether_ui_kit::Tone;
use labtether_ui_state::{DeviceStatus, NodeMetrics, NodeRecord, RuleBreach, title_case};

use super::Ui;
use super::connected_devices::is_connected;

/// What an agent measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Measure {
    Cpu,
    Memory,
    Disk,
    Received,
    Sent,
    Temperature,
}

impl Measure {
    pub const ALL: [Self; 6] = [
        Self::Cpu,
        Self::Memory,
        Self::Disk,
        Self::Temperature,
        Self::Received,
        Self::Sent,
    ];
    /// The ones that say whether a device has room left.
    pub const MAIN: [Self; 3] = [Self::Cpu, Self::Memory, Self::Disk];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Disk => "Disk",
            Self::Received => "Network received",
            Self::Sent => "Network sent",
            Self::Temperature => "Temperature",
        }
    }

    /// The name the Hub gives it, in the history and in alert rules.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu_percent",
            Self::Memory => "memory_percent",
            Self::Disk => "disk_percent",
            Self::Received => "network_rx_bytes_per_sec",
            Self::Sent => "network_tx_bytes_per_sec",
            Self::Temperature => "temperature_celsius",
        }
    }

    pub const fn value(self, metrics: &NodeMetrics) -> Option<f64> {
        match self {
            Self::Cpu => metrics.cpu_percent,
            Self::Memory => metrics.memory_percent,
            Self::Disk => metrics.disk_percent,
            Self::Received => metrics.network_rx_bytes_per_sec,
            Self::Sent => metrics.network_tx_bytes_per_sec,
            Self::Temperature => metrics.temperature_celsius,
        }
    }

    pub fn write(self, value: f64) -> String {
        match self {
            Self::Cpu | Self::Memory | Self::Disk => format!("{value:.0}%"),
            Self::Received | Self::Sent => rate(value),
            Self::Temperature => format!("{value:.0} \u{b0}C"),
        }
    }

    /// The top of a chart that holds `highest`: a round number that is easy to halve.
    pub fn top(self, highest: f64) -> f64 {
        match self {
            Self::Cpu | Self::Memory | Self::Disk => 100.0,
            Self::Temperature => 100.0_f64.max(highest),
            Self::Received | Self::Sent => {
                let unit = 1024_f64.powf(highest.max(1024.0).log(1024.0).floor());
                let steps = [1.0, 2.0, 4.0, 10.0, 20.0, 40.0, 100.0, 200.0, 400.0];
                let fits = steps.into_iter().find(|step| step * unit >= highest);
                fits.unwrap_or(1024.0) * unit
            }
        }
    }

    /// The breach of an alert rule that watches this.
    pub fn breach(self, node: &NodeRecord) -> Option<&RuleBreach> {
        node.breaches
            .iter()
            .find(|breach| breach.metric == self.name())
    }
}

fn rate(bytes: f64) -> String {
    let units = ["B/s", "KiB/s", "MiB/s", "GiB/s"];
    let mut value = bytes.max(0.0);
    let mut unit = 0;
    while value.round() >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let digits = usize::from(unit > 0 && value < 9.95 && (value * 10.0).round() % 10.0 != 0.0);
    format!("{value:.digits$} {}", units[unit])
}

/// The latest value, or why there is none. Nothing for a device that is offline, that has not
/// checked in yet or that no agent measures: its state says so already.
pub(super) fn latest(node: &NodeRecord, measure: Measure) -> Option<String> {
    let status = DeviceStatus::parse(&node.status);
    match &node.metrics {
        _ if status == DeviceStatus::Offline => None,
        Some(metrics) => Some(
            measure
                .value(metrics)
                .map_or_else(|| "Not measured".to_owned(), |value| measure.write(value)),
        ),
        None if status == DeviceStatus::Unknown || is_connected(node) => None,
        None => Some("No data".to_owned()),
    }
}

pub(super) fn breach_tone(breach: &RuleBreach) -> Tone {
    match breach.severity.as_str() {
        "critical" => Tone::Bad,
        _ => Tone::Warn,
    }
}

/// "CPU above 90% since 21:12", with the limit of the alert rule.
pub(super) fn breach_words(ui: &Ui, breach: &RuleBreach) -> String {
    let words = rule_words(breach);
    ui.clock.since(&words, Some(breach.since_unix))
}

fn rule_words(breach: &RuleBreach) -> String {
    let measure = Measure::ALL
        .into_iter()
        .find(|measure| measure.name() == breach.metric);
    let relation = match breach.comparator.as_str() {
        "gt" => "above",
        "gte" => "at or above",
        "lt" => "below",
        "lte" => "at or below",
        _ => "at",
    };
    let limit = match measure {
        // As the rule says it: 92.5% is not 93%.
        Some(Measure::Cpu | Measure::Memory | Measure::Disk) => format!("{}%", breach.threshold),
        Some(Measure::Temperature) => format!("{} \u{b0}C", breach.threshold),
        Some(measure) => measure.write(breach.threshold),
        None => breach.threshold.to_string(),
    };
    let name = measure.map_or_else(
        || title_case(&breach.metric.replace('_', " ")),
        |measure| measure.label().to_owned(),
    );
    format!("{name} {relation} {limit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the words name another limit than the rule has, so a person looks for a fault
    /// that is not there.
    #[test]
    fn a_breach_names_the_limit_of_the_rule() {
        let mut breach = RuleBreach {
            rule: "Busy".to_owned(),
            metric: "cpu_percent".to_owned(),
            comparator: "gt".to_owned(),
            threshold: 92.5,
            severity: "warning".to_owned(),
            since_unix: 0,
        };
        assert_eq!(rule_words(&breach), "CPU above 92.5%");
        breach.metric = "network_rx_bytes_per_sec".to_owned();
        breach.comparator = "lte".to_owned();
        breach.threshold = 1_572_864.0;
        assert_eq!(
            rule_words(&breach),
            "Network received at or below 1.5 MiB/s"
        );
    }

    /// Risk: a chart cuts off its highest value, or its scale has a label nobody can read.
    #[test]
    fn a_chart_of_a_rate_has_a_round_top_above_its_values() {
        for (highest, top) in [
            (0.0, "1 KiB/s"),
            (1_100.0, "2 KiB/s"),
            (2_500_000.0, "4 MiB/s"),
            (900_000.0, "1 MiB/s"),
            (1_040_000.0, "1 MiB/s"),
            (120_000.0, "200 KiB/s"),
        ] {
            let value = Measure::Sent.top(highest);
            assert!(value >= highest);
            assert_eq!(Measure::Sent.write(value), top, "{highest}");
        }
    }
}
