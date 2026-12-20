//! Synthetic HTTP/TCP check definitions, result ingestion, and uptime/p95 calculations.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::TelemetryError;

/// Default maximum results retained per synthetic check in memory.
pub const DEFAULT_RESULTS_PER_CHECK: usize = 2_048;

/// Supported synthetic probe protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyntheticKind {
    Http,
    Tcp,
}

impl SyntheticKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Tcp => "tcp",
        }
    }
}

impl fmt::Display for SyntheticKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SyntheticKind {
    type Err = TelemetryError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "http" => Ok(Self::Http),
            "tcp" => Ok(Self::Tcp),
            _ => Err(TelemetryError::InvalidSynthetic("unsupported kind")),
        }
    }
}

/// Definition of an HTTP or TCP synthetic check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntheticCheck {
    pub id: String,
    pub name: String,
    pub kind: SyntheticKind,
    pub target: String,
    pub interval_secs: u32,
    pub timeout_ms: u32,
    pub enabled: bool,
}

/// Single execution result for a synthetic check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyntheticResult {
    pub check_id: String,
    pub ok: bool,
    pub latency_ms: Option<f64>,
    pub status_detail: String,
    pub checked_unix: i64,
}

/// Uptime and latency summary computed across retained synthetic results.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SyntheticStats {
    pub total: usize,
    pub ok_count: usize,
    pub uptime_percent: f64,
    pub p95_latency_ms: Option<f64>,
}

/// In-memory registry of synthetic checks and bounded result histories.
#[derive(Debug, Clone)]
pub struct SyntheticRegistry {
    max_results_per_check: usize,
    checks: BTreeMap<String, SyntheticCheck>,
    results: BTreeMap<String, VecDeque<SyntheticResult>>,
}

impl Default for SyntheticRegistry {
    fn default() -> Self {
        Self::new(DEFAULT_RESULTS_PER_CHECK)
    }
}

impl SyntheticRegistry {
    pub fn new(max_results_per_check: usize) -> Self {
        Self {
            max_results_per_check: max_results_per_check.max(1),
            checks: BTreeMap::new(),
            results: BTreeMap::new(),
        }
    }

    pub fn register(&mut self, mut check: SyntheticCheck) -> Result<(), TelemetryError> {
        check.id = check.id.trim().to_owned();
        check.name = check.name.trim().to_owned();
        check.target = check.target.trim().to_owned();
        validate_required_text("id", &check.id)?;
        validate_required_text("name", &check.name)?;
        validate_required_text("target", &check.target)?;
        if check.interval_secs == 0 {
            return Err(TelemetryError::InvalidSynthetic(
                "interval_secs must be positive",
            ));
        }
        if check.timeout_ms == 0 {
            return Err(TelemetryError::InvalidSynthetic(
                "timeout_ms must be positive",
            ));
        }
        self.checks.insert(check.id.clone(), check);
        Ok(())
    }

    pub fn remove(&mut self, check_id: &str) -> Option<SyntheticCheck> {
        let key = check_id.trim();
        self.results.remove(key);
        self.checks.remove(key)
    }

    pub fn get(&self, check_id: &str) -> Option<&SyntheticCheck> {
        self.checks.get(check_id.trim())
    }

    pub fn list(&self) -> Vec<SyntheticCheck> {
        self.checks.values().cloned().collect()
    }

    pub fn record_result(&mut self, mut result: SyntheticResult) -> Result<(), TelemetryError> {
        result.check_id = result.check_id.trim().to_owned();
        if !self.checks.contains_key(&result.check_id) {
            return Err(TelemetryError::SyntheticCheckNotFound(result.check_id));
        }
        if let Some(latency_ms) = result.latency_ms
            && (!latency_ms.is_finite() || latency_ms < 0.0)
        {
            return Err(TelemetryError::InvalidLatency);
        }
        if result.status_detail.as_bytes().contains(&0) {
            return Err(TelemetryError::InvalidSynthetic(
                "status_detail contains NUL",
            ));
        }

        let ring = self
            .results
            .entry(result.check_id.clone())
            .or_insert_with(|| VecDeque::with_capacity(self.max_results_per_check.min(64)));
        if ring.len() == self.max_results_per_check {
            ring.pop_front();
        }
        ring.push_back(result);
        Ok(())
    }

    pub fn results(
        &self,
        check_id: &str,
        since_unix: Option<i64>,
    ) -> Result<Vec<SyntheticResult>, TelemetryError> {
        let key = check_id.trim();
        if !self.checks.contains_key(key) {
            return Err(TelemetryError::SyntheticCheckNotFound(key.to_owned()));
        }
        let Some(ring) = self.results.get(key) else {
            return Ok(Vec::new());
        };
        Ok(ring
            .iter()
            .filter(|result| since_unix.is_none_or(|since| result.checked_unix >= since))
            .cloned()
            .collect())
    }

    /// Computes uptime percentage and nearest-rank p95 latency for a registered check.
    pub fn stats(
        &self,
        check_id: &str,
        since_unix: Option<i64>,
    ) -> Result<Option<SyntheticStats>, TelemetryError> {
        let matching = self.results(check_id, since_unix)?;
        let total = matching.len();
        if total == 0 {
            return Ok(None);
        }
        let ok_count = matching.iter().filter(|result| result.ok).count();
        let uptime_percent = (ok_count as f64 / total as f64) * 100.0;

        let mut latencies: Vec<f64> = matching
            .iter()
            .filter_map(|result| result.latency_ms)
            .collect();
        let p95_latency_ms = if latencies.is_empty() {
            None
        } else {
            latencies.sort_by(f64::total_cmp);
            let rank = ((latencies.len() as u128) * 95).div_ceil(100) as usize;
            let idx = rank.saturating_sub(1).min(latencies.len() - 1);
            Some(latencies[idx])
        };

        Ok(Some(SyntheticStats {
            total,
            ok_count,
            uptime_percent,
            p95_latency_ms,
        }))
    }

    /// Removes all synthetic results checked strictly before `cutoff_unix` and returns the removed count.
    pub fn prune_before(&mut self, cutoff_unix: i64) -> usize {
        let mut removed = 0_usize;
        self.results.retain(|_, ring| {
            let before = ring.len();
            ring.retain(|result| result.checked_unix >= cutoff_unix);
            removed += before - ring.len();
            !ring.is_empty()
        });
        removed
    }
}

fn validate_required_text(field: &'static str, value: &str) -> Result<(), TelemetryError> {
    if value.is_empty() || value.as_bytes().contains(&0) {
        return Err(TelemetryError::InvalidSynthetic(field));
    }
    Ok(())
}
