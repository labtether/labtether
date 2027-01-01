//! Bounded per-asset metric ring buffers and time-window rollups.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::TelemetryError;
use super::retention::SECS_PER_HOUR;

/// Default maximum metric points retained per asset in memory.
pub const DEFAULT_POINTS_PER_ASSET: usize = 4_096;

/// Maximum UTF-8 byte length for an asset identifier on an ingested metric point.
pub const MAX_METRIC_IDENTITY_BYTES: usize = 1_024;

/// Maximum UTF-8 byte length for a metric name on an ingested metric point.
pub const MAX_METRIC_NAME_BYTES: usize = 256;

/// Single numeric metric observation for an asset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricPoint {
    pub asset_id: String,
    pub metric: String,
    pub value: f64,
    pub recorded_unix: i64,
}

/// Supported lookback windows for telemetry queries and rollups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TelemetryWindow {
    #[serde(rename = "1h")]
    OneHour,
    #[serde(rename = "6h")]
    SixHours,
    #[serde(rename = "24h")]
    TwentyFourHours,
    #[serde(rename = "7d")]
    SevenDays,
}

impl TelemetryWindow {
    pub const fn duration_secs(self) -> i64 {
        match self {
            Self::OneHour => SECS_PER_HOUR,
            Self::SixHours => 6 * SECS_PER_HOUR,
            Self::TwentyFourHours => 24 * SECS_PER_HOUR,
            Self::SevenDays => 7 * 24 * SECS_PER_HOUR,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OneHour => "1h",
            Self::SixHours => "6h",
            Self::TwentyFourHours => "24h",
            Self::SevenDays => "7d",
        }
    }
}

impl fmt::Display for TelemetryWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TelemetryWindow {
    type Err = TelemetryError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1h" => Ok(Self::OneHour),
            "6h" => Ok(Self::SixHours),
            "24h" => Ok(Self::TwentyFourHours),
            "7d" => Ok(Self::SevenDays),
            other => Err(TelemetryError::InvalidWindow(other.to_owned())),
        }
    }
}

/// Aggregate summary for metric points matching a query window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RollupStats {
    pub min: f64,
    pub max: f64,
    pub avg: f64,
    pub latest: f64,
    pub count: usize,
}

/// Bounded per-asset ring-buffer store for numeric metric points.
#[derive(Debug, Clone)]
pub struct TelemetryStore {
    capacity_per_asset: usize,
    assets: BTreeMap<String, VecDeque<MetricPoint>>,
}

impl Default for TelemetryStore {
    fn default() -> Self {
        Self::new(DEFAULT_POINTS_PER_ASSET)
    }
}

impl TelemetryStore {
    pub fn new(capacity_per_asset: usize) -> Self {
        Self {
            capacity_per_asset: capacity_per_asset.max(1),
            assets: BTreeMap::new(),
        }
    }

    pub fn capacity_per_asset(&self) -> usize {
        self.capacity_per_asset
    }

    pub fn len(&self) -> usize {
        self.assets.values().map(VecDeque::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.assets.values().all(VecDeque::is_empty)
    }

    pub fn asset_len(&self, asset_id: &str) -> usize {
        self.assets.get(asset_id.trim()).map_or(0, VecDeque::len)
    }

    /// Drops what was measured on a device that was removed.
    pub fn forget_asset(&mut self, asset_id: &str) {
        self.assets.remove(asset_id);
    }

    /// Validates and appends one metric point, evicting the oldest point for that asset when full.
    pub fn ingest(&mut self, mut point: MetricPoint) -> Result<(), TelemetryError> {
        if !point.value.is_finite() {
            return Err(TelemetryError::NonFiniteMetricValue);
        }
        point.asset_id = point.asset_id.trim().to_owned();
        point.metric = point.metric.trim().to_owned();
        validate_metric_field("asset_id", &point.asset_id, MAX_METRIC_IDENTITY_BYTES)?;
        validate_metric_field("metric", &point.metric, MAX_METRIC_NAME_BYTES)?;

        let ring = self
            .assets
            .entry(point.asset_id.clone())
            .or_insert_with(|| VecDeque::with_capacity(self.capacity_per_asset.min(64)));
        if ring.len() == self.capacity_per_asset {
            ring.pop_front();
        }
        ring.push_back(point);
        Ok(())
    }

    /// Returns matching metric points inside `[now_unix - window, now_unix]`, ordered oldest first.
    pub fn query_points(
        &self,
        asset_id: &str,
        metric: &str,
        window: TelemetryWindow,
        now_unix: i64,
    ) -> Vec<MetricPoint> {
        let asset_key = asset_id.trim();
        let metric_key = metric.trim();
        let Some(ring) = self.assets.get(asset_key) else {
            return Vec::new();
        };
        let cutoff = now_unix.saturating_sub(window.duration_secs());
        let mut points: Vec<MetricPoint> = ring
            .iter()
            .filter(|point| {
                point.metric == metric_key
                    && point.recorded_unix >= cutoff
                    && point.recorded_unix <= now_unix
            })
            .cloned()
            .collect();
        points.sort_by_key(|point| point.recorded_unix);
        points
    }

    /// Computes rollup statistics for matching metric points inside `[now_unix - window, now_unix]`.
    pub fn query_rollup(
        &self,
        asset_id: &str,
        metric: &str,
        window: TelemetryWindow,
        now_unix: i64,
    ) -> Option<RollupStats> {
        let points = self.query_points(asset_id, metric, window, now_unix);
        let first = points.first()?;
        let mut min = first.value;
        let mut max = first.value;
        let mut sum = 0.0_f64;
        for point in &points {
            if point.value < min {
                min = point.value;
            }
            if point.value > max {
                max = point.value;
            }
            sum += point.value;
        }
        let count = points.len();
        let latest = points.last().map_or(first.value, |point| point.value);
        Some(RollupStats {
            min,
            max,
            avg: sum / count as f64,
            latest,
            count,
        })
    }

    /// Removes all metric points recorded strictly before `cutoff_unix` and returns the removed count.
    pub fn prune_before(&mut self, cutoff_unix: i64) -> usize {
        let mut removed = 0_usize;
        self.assets.retain(|_, ring| {
            let before = ring.len();
            ring.retain(|point| point.recorded_unix >= cutoff_unix);
            removed += before - ring.len();
            !ring.is_empty()
        });
        removed
    }
}

fn validate_metric_field(
    name: &'static str,
    value: &str,
    max_bytes: usize,
) -> Result<(), TelemetryError> {
    if value.is_empty() || value.len() > max_bytes || value.as_bytes().contains(&0) {
        return Err(TelemetryError::InvalidMetric(name));
    }
    Ok(())
}
