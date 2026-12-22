//! The output of one container. It keeps the newest lines and forgets the oldest ones, so a
//! container that writes all day does not fill the memory.

use std::collections::VecDeque;

use labtether_client_core::containers::LogLineRecord;

use super::ContainerKey;

/// How many old lines a person can ask for.
pub const LOG_TAILS: [u32; 3] = [100, 500, 2_000];
const MAX_LINES: usize = 5_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Docker's own time. Empty for a line of this app, such as "120 lines left out".
    pub time: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogState {
    Connecting,
    Live,
    /// Since this time.
    Paused(i64),
    /// The container stopped or the connection was lost.
    Ended {
        reason: String,
        unix: i64,
    },
}

/// How the rows on screen changed: some went at the top, some came at the bottom.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogChange {
    pub gone: usize,
    pub new: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogView {
    /// Tells lines of this reading from lines of an earlier one.
    pub id: u64,
    pub key: ContainerKey,
    pub container_id: String,
    pub host_name: String,
    pub tail: u32,
    pub times: bool,
    pub state: LogState,
    query: String,
    lines: VecDeque<LogLine>,
    bytes: usize,
    /// Number of the first line that is still here, counted since the start.
    first: u64,
    shown: VecDeque<u64>,
    /// After a pause the Hub sends the last second again. These lines are here already.
    seen_until: Option<String>,
}

impl LogView {
    pub fn new(id: u64, key: ContainerKey, container_id: String, host_name: String) -> Self {
        Self {
            id,
            key,
            container_id,
            host_name,
            tail: LOG_TAILS[1],
            times: false,
            state: LogState::Connecting,
            query: String::new(),
            lines: VecDeque::new(),
            bytes: 0,
            first: 0,
            shown: VecDeque::new(),
            seen_until: None,
        }
    }

    /// Starts from nothing, such as with another number of old lines.
    pub fn restart(&mut self, id: u64, tail: u32) {
        self.id = id;
        self.tail = tail;
        self.state = LogState::Connecting;
        self.seen_until = None;
        self.lines.clear();
        self.shown.clear();
        (self.bytes, self.first) = (0, 0);
    }

    /// Goes on after a pause and keeps the lines.
    pub fn resume(&mut self, id: u64) {
        self.id = id;
        self.state = LogState::Connecting;
        self.seen_until = self.last_time().map(str::to_owned);
    }

    /// Docker's time of the newest line.
    pub fn last_time(&self) -> Option<&str> {
        let mut lines = self.lines.iter().rev();
        lines
            .find(|line| !line.time.is_empty())
            .map(|line| line.time.as_str())
    }

    pub fn is_reading(&self) -> bool {
        matches!(self.state, LogState::Connecting | LogState::Live)
    }

    pub fn push(&mut self, skipped: u64, lines: Vec<LogLineRecord>) -> LogChange {
        let mut change = LogChange::default();
        if skipped > 0 {
            let text = match skipped {
                1 => "1 line left out".to_owned(),
                count => format!("{count} lines left out"),
            };
            let time = String::new();
            self.add(LogLine { time, text }, &mut change);
        }
        for line in lines {
            if let Some(seen) = &self.seen_until {
                if line.time <= *seen {
                    continue;
                }
                self.seen_until = None;
            }
            let LogLineRecord { time, text, .. } = line;
            self.add(LogLine { time, text }, &mut change);
        }
        change
    }

    fn add(&mut self, line: LogLine, change: &mut LogChange) {
        self.bytes += line.text.len();
        if self.matches(&line) {
            self.shown.push_back(self.first + self.lines.len() as u64);
            change.new += 1;
        }
        self.lines.push_back(line);
        while self.lines.len() > MAX_LINES || self.bytes > MAX_BYTES {
            let Some(old) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= old.text.len();
            if self.shown.front() == Some(&self.first) {
                self.shown.pop_front();
                change.gone += 1;
            }
            self.first += 1;
        }
    }

    fn matches(&self, line: &LogLine) -> bool {
        self.query.is_empty() || line.text.to_lowercase().contains(&self.query)
    }

    pub fn search(&mut self, query: &str) {
        self.query = query.trim().to_lowercase();
        let lines = self.lines.iter().zip(self.first..);
        self.shown = lines
            .filter(|(line, _)| self.matches(line))
            .map(|(_, number)| number)
            .collect();
    }

    pub fn is_searching(&self) -> bool {
        !self.query.is_empty()
    }

    pub fn shown_count(&self) -> usize {
        self.shown.len()
    }

    pub fn shown_at(&self, row: usize) -> Option<&LogLine> {
        let number = self.shown.get(row)?.checked_sub(self.first)?;
        self.lines.get(usize::try_from(number).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(second: usize, text: &str) -> LogLineRecord {
        LogLineRecord {
            time: format!(
                "2026-11-02T10:{:02}:{:02}.000000000Z",
                second / 60,
                second % 60
            ),
            text: text.to_owned(),
            is_error: false,
        }
    }

    /// Risk: heavy output grows without end, the rows on screen no longer match the lines that
    /// are kept, or lines come twice after a pause.
    #[test]
    fn only_the_newest_lines_stay_and_none_comes_twice() {
        let key = ContainerKey {
            host: "d1".to_owned(),
            name: "web".to_owned(),
        };
        let mut log = LogView::new(1, key, "c1".to_owned(), "docker01".to_owned());
        log.search("Error");
        let mut rows = 0;
        for round in 0..12 {
            let text = |n: usize| {
                if n.is_multiple_of(10) {
                    "an ERROR"
                } else {
                    "fine"
                }
            };
            let lines = (0..1_000).map(|n| line(round, text(n))).collect();
            let change = log.push(0, lines);
            rows = rows + change.new - change.gone;
            assert_eq!(rows, log.shown_count());
        }
        assert_eq!((log.lines.len(), log.shown_count()), (MAX_LINES, 500));
        assert!((0..500).all(|row| log.shown_at(row).unwrap().text == "an ERROR"));
        log.search("");
        assert_eq!(log.shown_count(), MAX_LINES);

        log.push(0, vec![line(100, "last")]);
        log.resume(2);
        let again = vec![line(99, "x"), line(100, "last"), line(101, "new")];
        assert_eq!(log.push(0, again).new, 1);
        log.push(3, Vec::new());
        assert_eq!(log.shown_at(4_999).unwrap().text, "3 lines left out");
        log.restart(3, 100);
        let long = "x".repeat(MAX_BYTES / 4);
        log.push(0, (0..9).map(|n| line(n, &long)).collect());
        assert!(log.bytes <= MAX_BYTES && log.lines.len() == 4);
    }
}
