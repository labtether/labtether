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
    /// Pre-parsed Unix seconds for [`Self::time`] so rendering rows never re-parses RFC 3339.
    pub unix: Option<i64>,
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
            self.add(
                LogLine {
                    time,
                    unix: None,
                    text,
                },
                &mut change,
            );
        }
        for line in lines {
            if let Some(seen) = &self.seen_until {
                if line.time <= *seen {
                    continue;
                }
                self.seen_until = None;
            }
            let LogLineRecord { time, text, .. } = line;
            let unix = parse_rfc3339_unix(&time);
            self.add(LogLine { time, unix, text }, &mut change);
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
        self.query.is_empty() || crate::logs::contains_ignoring_case(&line.text, &self.query)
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

/// Parses an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.frac](Z|+HH:MM|-HH:MM)`) into Unix seconds.
fn parse_rfc3339_unix(raw: &str) -> Option<i64> {
    let b = raw.trim().as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let digits =
        |r: std::ops::Range<usize>| std::str::from_utf8(b.get(r)?).ok()?.parse::<i64>().ok();
    let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let (hour, minute, second) = (digits(11..13)?, digits(14..16)?, digits(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let mut i = 19;
    if b.get(i) == Some(&b'.') {
        i += 1;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    let offset_secs = match *b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if i + 6 == b.len() && b[i + 3] == b':' => {
            let oh = digits(i + 1..i + 3)?;
            let om = digits(i + 4..i + 6)?;
            if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
                return None;
            }
            let total = oh * 3_600 + om * 60;
            if sign == b'+' { total } else { -total }
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second.min(59) - offset_secs)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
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

    /// Risk: pre-parsed container log timestamps drift from RFC 3339 or break timezone offsets.
    #[test]
    fn parses_rfc3339_timestamps_once_on_ingest() {
        assert_eq!(parse_rfc3339_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_unix("2026-11-02T10:00:05.123456789Z"),
            Some(1_793_613_605)
        );
        assert_eq!(
            parse_rfc3339_unix("2026-11-02T21:00:05+11:00"),
            Some(1_793_613_605)
        );
        assert_eq!(parse_rfc3339_unix(""), None);
        assert_eq!(parse_rfc3339_unix("not-a-timestamp"), None);
    }
}
