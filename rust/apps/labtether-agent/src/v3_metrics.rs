//! What the device measures for its heartbeat: processor, memory, disk, network and
//! temperature. A value that was not measured is left out, so that nobody reads it as zero.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use labtether_agent_platform::{Sample, Sampler, SysPaths};

/// Shares and rates compare two readings. Over a shorter time they say little.
const MIN_BETWEEN_READINGS: Duration = Duration::from_secs(1);

pub struct Measurements(Mutex<State>);

struct State {
    sampler: Sampler,
    last: Option<Reading>,
}

#[derive(Clone, Copy)]
struct Reading {
    sample: Sample,
    at: Instant,
    /// There was a reading before this one to compare with.
    has_rates: bool,
}

impl Default for Measurements {
    fn default() -> Self {
        Self(Mutex::new(State {
            sampler: Sampler::new(SysPaths::default()),
            last: None,
        }))
    }
}

impl Measurements {
    pub fn add_to(&self, metadata: &mut BTreeMap<String, String>, now: Instant) {
        let reading = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.read(now)
        };
        for (key, value) in measured(&reading.sample, reading.has_rates) {
            metadata.insert(key.to_owned(), format!("{value:.2}"));
        }
    }
}

impl State {
    fn read(&mut self, now: Instant) -> Reading {
        if let Some(last) = self.last
            && now.saturating_duration_since(last.at) < MIN_BETWEEN_READINGS
        {
            return last;
        }
        let (sample, warning) = self.sampler.collect(now);
        if let Some(warning) = warning {
            log::debug!("no temperature: {warning}");
        }
        let reading = Reading {
            sample,
            at: now,
            has_rates: self.last.is_some(),
        };
        self.last = Some(reading);
        reading
    }
}

/// The values that mean something. The sampler writes zero for what it could not read, and a
/// running system never uses no memory or no disk at all.
fn measured(sample: &Sample, has_rates: bool) -> Vec<(&'static str, f64)> {
    let has_network = has_rates && sample.net_rx_bytes + sample.net_tx_bytes > 0.0;
    [
        ("cpu_percent", has_rates.then_some(sample.cpu_percent)),
        ("memory_percent", above_zero(sample.memory_percent)),
        ("disk_percent", above_zero(sample.disk_percent)),
        (
            "network_rx_bytes_per_sec",
            has_network.then_some(sample.net_rx_bytes_per_sec),
        ),
        (
            "network_tx_bytes_per_sec",
            has_network.then_some(sample.net_tx_bytes_per_sec),
        ),
        ("temp_celsius", sample.temp_celsius),
    ]
    .into_iter()
    .filter_map(|(key, value)| Some((key, value.filter(|value| value.is_finite())?)))
    .collect()
}

fn above_zero(value: f64) -> Option<f64> {
    (value > 0.0).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a device shows 0% processor and no traffic because nothing was measured yet, or
    /// a temperature it has no sensor for.
    #[test]
    fn only_measured_values_are_sent() {
        let measurements = Measurements::default();
        let start = Instant::now();
        let mut first = BTreeMap::new();
        measurements.add_to(&mut first, start);
        assert!(!first.contains_key("cpu_percent"));
        assert!(!first.contains_key("network_rx_bytes_per_sec"));
        assert!(first["memory_percent"].parse::<f64>().unwrap() > 0.0);

        let mut second = BTreeMap::new();
        measurements.add_to(&mut second, start + Duration::from_secs(15));
        let cpu: f64 = second["cpu_percent"].parse().unwrap();
        assert!((0.0..=100.0).contains(&cpu));

        assert_eq!(measured(&Sample::default(), false), []);
    }
}
