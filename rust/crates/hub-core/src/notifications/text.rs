//! The words of a message.

use super::{Item, Phase, Topic};
use crate::alerting::Severity;

/// A message with more lines than this says how many more there are.
const MOST_LINES: usize = 30;
const LONGEST_NAME: usize = 64;
const LONGEST_SUMMARY: usize = 200;

/// What one message says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    /// The whole message when there is only one thing to say.
    pub title: String,
    pub lines: Vec<String>,
    pub severity: Severity,
    /// Everything in it is over.
    pub is_good_news: bool,
}

impl Text {
    /// The lines after the title, or the title again when that is all.
    pub fn body(&self) -> String {
        if self.lines.is_empty() {
            self.title.clone()
        } else {
            self.lines.join("\n")
        }
    }
}

/// Writes the message about `items`. `time` writes a time for the person who reads it.
pub fn compose(items: &[Item], left_out: usize, time: &dyn Fn(i64) -> String) -> Text {
    let is_good_news = items.iter().all(|item| item.phase == Phase::Ended);
    let lasting = items.iter().filter(|item| item.phase != Phase::Ended);
    let severity = lasting.map(|item| item.severity).max();
    let (title, lines) = match items {
        [item] if left_out == 0 => {
            let more = (item.phase == Phase::Restless).then(|| {
                "No more messages about it until it stays the same for 15 minutes.".to_owned()
            });
            (sentence(item, time), more.into_iter().collect())
        }
        _ => {
            let shown = items.iter().take(MOST_LINES);
            let mut lines: Vec<String> = shown.map(|item| sentence(item, time)).collect();
            let more = items.len().saturating_sub(MOST_LINES) + left_out;
            if more > 0 {
                lines.push(format!("and {more} more"));
            }
            (headline(items, left_out), lines)
        }
    };
    Text {
        title,
        lines,
        severity: severity.unwrap_or(Severity::Info),
        is_good_news,
    }
}

/// "20 devices are offline, 2 devices are back online, 1 more alert".
fn headline(items: &[Item], left_out: usize) -> String {
    let count = |phase| {
        let same = |item: &&Item| item.topic == Topic::Offline && item.phase == phase;
        items.iter().filter(same).count()
    };
    let (gone, back) = (count(Phase::Started), count(Phase::Ended));
    let other = items.len() - gone - back + left_out;
    let devices = |count: usize, words: &str| match count {
        0 => None,
        1 => Some(format!("1 device is {words}")),
        _ => Some(format!("{count} devices are {words}")),
    };
    let mut parts: Vec<String> = devices(gone, "offline")
        .into_iter()
        .chain(devices(back, "back online"))
        .collect();
    let more = if parts.is_empty() { "" } else { "more " };
    match other {
        0 => {}
        1 => parts.push(format!("1 {more}alert")),
        _ => parts.push(format!("{other} {more}alerts")),
    }
    parts.join(", ")
}

/// One line about one device, such as "nas01 is offline since 21:12".
fn sentence(item: &Item, time: &dyn Fn(i64) -> String) -> String {
    let name = clean(&item.name, LONGEST_NAME);
    let summary = clean(&item.summary, LONGEST_SUMMARY);
    let state = match item.topic {
        Topic::Offline => Some("offline".to_owned()),
        Topic::Status if summary.eq_ignore_ascii_case("degraded") => Some("degraded".to_owned()),
        Topic::Status | Topic::Other => None,
    };
    let times = (item.since_unix.map(time), item.until_unix.map(time));
    let since = |words: String| match &times.0 {
        Some(since) => format!("{words} since {since}"),
        None => words,
    };
    match (item.phase, state) {
        (Phase::Started, Some(state)) => since(format!("{name} is {state}")),
        (Phase::Started, None) if item.topic == Topic::Status => {
            since(format!("{name} reports \"{summary}\""))
        }
        (Phase::Started, None) => format!("{name}: {summary}"),
        (Phase::Ended, _) if item.topic == Topic::Offline => format!("{name} is back online"),
        (Phase::Ended, _) if item.topic == Topic::Status => format!("{name} is OK again"),
        (Phase::Ended, _) => format!("{name} recovered: {summary}"),
        (Phase::Passed, state) => {
            let what = match state {
                Some(state) => format!("{name} was {state}"),
                None => format!("{name}: {summary}"),
            };
            match times {
                (Some(since), Some(until)) => format!("{what} from {since} to {until}"),
                (_, Some(until)) => format!("{what} until {until}"),
                _ => what,
            }
        }
        (Phase::Restless, _) if item.topic == Topic::Offline => {
            format!("{name} keeps going offline and coming back")
        }
        (Phase::Restless, _) => format!("{name} keeps having the same alert: {summary}"),
    }
}

/// A device chooses its own name, so it must not break a line, a header or a chat command.
fn clean(text: &str, longest: usize) -> String {
    let spaces = |c: char| if c.is_control() { ' ' } else { c };
    let clean: String = text.trim().chars().map(spaces).collect();
    if clean.chars().count() <= longest {
        return clean;
    }
    let mut short: String = clean.chars().take(longest - 1).collect();
    short.push('\u{2026}');
    short
}
