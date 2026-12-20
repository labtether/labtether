//! Bounded structured log buffer and query filtering.

use std::collections::VecDeque;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::TelemetryError;

/// Default maximum log entries retained in memory.
pub const DEFAULT_LOG_CAPACITY: usize = 10_000;

/// Maximum UTF-8 byte length for a log entry asset identifier.
pub const MAX_LOG_ASSET_ID_BYTES: usize = 1_024;

/// Maximum UTF-8 byte length for a log entry source name.
pub const MAX_LOG_SOURCE_BYTES: usize = 256;

/// Maximum UTF-8 byte length for a log message.
pub const MAX_LOG_MESSAGE_BYTES: usize = 64 * 1024;

/// Severity level ordered from least to most severe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LogLevel {
    type Err = TelemetryError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "trace" => Ok(Self::Trace),
            "debug" => Ok(Self::Debug),
            "info" => Ok(Self::Info),
            "warn" | "warning" => Ok(Self::Warn),
            "error" | "err" => Ok(Self::Error),
            _ => Err(TelemetryError::InvalidLog("unknown level")),
        }
    }
}

/// Structured log entry stored in [`LogBuffer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub id: u64,
    pub asset_id: String,
    pub source: String,
    pub level: LogLevel,
    pub message: String,
    pub recorded_unix: i64,
}

/// Filter criteria for [`LogBuffer::query`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogFilter {
    pub asset_id: Option<String>,
    pub source: Option<String>,
    pub min_level: Option<LogLevel>,
    pub contains: Option<String>,
    pub since_unix: Option<i64>,
    pub limit: Option<usize>,
}

/// Bounded ring buffer storing structured log entries in insertion order.
#[derive(Debug, Clone)]
pub struct LogBuffer {
    capacity: usize,
    next_id: u64,
    entries: VecDeque<LogEntry>,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_LOG_CAPACITY)
    }
}

impl LogBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            next_id: 1,
            entries: VecDeque::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Validates and appends a log entry, evicting the oldest entry when full.
    pub fn push(
        &mut self,
        asset_id: impl Into<String>,
        source: impl Into<String>,
        level: LogLevel,
        message: impl Into<String>,
        recorded_unix: i64,
    ) -> Result<LogEntry, TelemetryError> {
        let asset_id = asset_id.into().trim().to_owned();
        let source = source.into().trim().to_owned();
        let message = message.into();

        if asset_id.len() > MAX_LOG_ASSET_ID_BYTES || asset_id.as_bytes().contains(&0) {
            return Err(TelemetryError::InvalidLog("asset_id"));
        }
        if source.is_empty()
            || source.len() > MAX_LOG_SOURCE_BYTES
            || source.as_bytes().contains(&0)
        {
            return Err(TelemetryError::InvalidLog("source"));
        }
        if message.len() > MAX_LOG_MESSAGE_BYTES || message.as_bytes().contains(&0) {
            return Err(TelemetryError::InvalidLog("message"));
        }

        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or(TelemetryError::InvalidLog("sequence exhausted"))?;

        let entry = LogEntry {
            id,
            asset_id,
            source,
            level,
            message,
            recorded_unix,
        };
        if self.entries.len() == self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(entry.clone());
        Ok(entry)
    }

    /// Queries retained log entries newest first.
    pub fn query(&self, filter: &LogFilter) -> Vec<LogEntry> {
        if filter.limit == Some(0) {
            return Vec::new();
        }
        let asset_filter = filter.asset_id.as_deref().map(str::trim);
        let source_filter = filter.source.as_deref().map(str::trim);
        let needle = filter.contains.as_deref().map(str::to_lowercase);
        let limit = filter.limit.unwrap_or(usize::MAX);

        let mut out = Vec::new();
        for entry in self.entries.iter().rev() {
            if let Some(asset_id) = asset_filter
                && entry.asset_id != asset_id
            {
                continue;
            }
            if let Some(source) = source_filter
                && entry.source != source
            {
                continue;
            }
            if let Some(min_level) = filter.min_level
                && entry.level < min_level
            {
                continue;
            }
            if let Some(since_unix) = filter.since_unix
                && entry.recorded_unix < since_unix
            {
                continue;
            }
            if let Some(ref substr) = needle
                && !entry.message.to_lowercase().contains(substr)
            {
                continue;
            }
            out.push(entry.clone());
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    /// Removes all log entries recorded strictly before `cutoff_unix` and returns the removed count.
    pub fn prune_before(&mut self, cutoff_unix: i64) -> usize {
        let before = self.entries.len();
        self.entries
            .retain(|entry| entry.recorded_unix >= cutoff_unix);
        before - self.entries.len()
    }
}
