//! Log lines as the Logs page shows them: newest first, filtered, and still while paused.

use crate::hub_action::Target;
use crate::rows::{RowFilter, Rows};

pub const DEFAULT_LOG_MAX_ROWS: usize = 10_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogRow {
    pub id: String,
    pub asset_id: String,
    pub asset_name: String,
    pub source: String,
    pub level: String,
    pub message: String,
    pub recorded_unix: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogLevelFilter {
    #[default]
    All,
    Warn,
    Error,
}

impl LogLevelFilter {
    pub const ALL: [LogLevelFilter; 3] = [Self::All, Self::Warn, Self::Error];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Warn => "Warnings and errors",
            Self::Error => "Errors",
        }
    }

    /// Returns true when `level` meets the filter threshold (`Warn` includes warn and error).
    pub fn matches(self, level: &str) -> bool {
        if self == Self::All {
            return true;
        }
        let n = level.trim();
        let err = n.eq_ignore_ascii_case("error")
            || n.eq_ignore_ascii_case("err")
            || n.eq_ignore_ascii_case("fatal")
            || n.eq_ignore_ascii_case("critical")
            || n.eq_ignore_ascii_case("crit");
        match self {
            Self::All => true,
            Self::Warn => {
                err || n.eq_ignore_ascii_case("warn") || n.eq_ignore_ascii_case("warning")
            }
            Self::Error => err,
        }
    }
}

/// What the Logs page shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogFilter {
    pub level: LogLevelFilter,
    /// Only the lines of this device.
    pub device: Option<Target>,
    /// Text that a row must hold in its device, source or message.
    pub query: String,
}

impl LogFilter {
    pub fn is_active(&self) -> bool {
        self.level != LogLevelFilter::All || self.device.is_some() || !self.query.trim().is_empty()
    }
}

impl RowFilter<LogRow> for LogFilter {
    fn shows(&self, row: &LogRow) -> bool {
        let query = self.query.trim();
        self.level.matches(&row.level)
            && self
                .device
                .as_ref()
                .is_none_or(|device| device.id == row.asset_id)
            && (query.is_empty()
                || [&row.asset_name, &row.source, &row.message]
                    .into_iter()
                    .any(|text| contains_ignoring_case(text, query)))
    }
}

/// Whether `text` holds `needle`, no matter the case.
pub(crate) fn contains_ignoring_case(text: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.is_ascii() {
        // The usual case, without a copy of every line.
        let (hay, pat) = (text.as_bytes(), needle.as_bytes());
        if hay.len() < pat.len() {
            return false;
        }
        let first = pat[0];
        let rest = &pat[1..];
        let limit = hay.len() - pat.len();
        for i in 0..=limit {
            if hay[i].eq_ignore_ascii_case(&first)
                && hay[i + 1..i + pat.len()].eq_ignore_ascii_case(rest)
            {
                return true;
            }
        }
        return false;
    }
    text.to_lowercase().contains(&needle.to_lowercase())
}

/// Log lines, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogStreamState {
    rows: Rows<LogRow, LogFilter>,
    max_rows: usize,
    /// When a person stopped the list from moving.
    pub paused_unix: Option<i64>,
}

impl Default for LogStreamState {
    fn default() -> Self {
        Self::new(DEFAULT_LOG_MAX_ROWS)
    }
}

impl LogStreamState {
    pub fn new(max_rows: usize) -> Self {
        Self {
            rows: Rows::default(),
            max_rows,
            paused_unix: None,
        }
    }

    pub const fn is_paused(&self) -> bool {
        self.paused_unix.is_some()
    }

    pub const fn rows(&self) -> &Rows<LogRow, LogFilter> {
        &self.rows
    }

    /// Replaces the lines, unless a person paused them. Keeps the newest when there are too many.
    pub fn set_rows(&mut self, mut rows: Vec<LogRow>) {
        if self.is_paused() {
            return;
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.recorded_unix));
        rows.truncate(self.max_rows);
        self.rows.set_items(rows);
    }

    pub fn set_level(&mut self, level: LogLevelFilter) {
        let filter = self.rows.filter().clone();
        self.rows.set_filter(LogFilter { level, ..filter });
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        let (filter, query) = (self.rows.filter().clone(), query.into());
        self.rows.set_filter(LogFilter { query, ..filter });
    }

    pub fn set_device(&mut self, device: Option<Target>) {
        let filter = self.rows.filter().clone();
        self.rows.set_filter(LogFilter { device, ..filter });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the warning filter drops errors, a paused list moves, or the lines grow without end.
    #[test]
    fn logs_filter_pause_and_bound() {
        let line = |id: &str, level: &str, unix: i64| LogRow {
            id: id.into(),
            level: level.into(),
            message: format!("Message {id}"),
            recorded_unix: unix,
            ..Default::default()
        };
        fn ids(logs: &LogStreamState) -> Vec<&str> {
            logs.rows().shown().map(|row| row.id.as_str()).collect()
        }
        let mut logs = LogStreamState::new(3);
        logs.set_rows(vec![
            line("1", "info", 1),
            line("2", "warn", 2),
            line("3", "error", 3),
            line("4", "info", 4),
        ]);
        assert_eq!(ids(&logs), ["4", "3", "2"]);
        logs.set_level(LogLevelFilter::Warn);
        assert_eq!(ids(&logs), ["3", "2"]);
        logs.set_level(LogLevelFilter::Error);
        assert_eq!(ids(&logs), ["3"]);
        logs.set_level(LogLevelFilter::All);
        logs.set_query(" MESSAGE 2 ");
        assert_eq!(ids(&logs), ["2"]);
        logs.paused_unix = Some(1);
        logs.set_rows(vec![line("5", "error", 5)]);
        assert_eq!(logs.rows().len(), 3);
    }
}
