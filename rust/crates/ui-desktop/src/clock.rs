//! Short local times. Every time in the app is written by this one helper.

use jiff::civil::Date;
use jiff::{Timestamp, Zoned};

/// The moment a page is drawn. All times on the page are written as seen from it.
#[derive(Debug, Clone)]
pub struct Clock {
    now: Zoned,
}

impl Clock {
    /// The computer's own time and time zone.
    pub fn system() -> Self {
        Self { now: Zoned::now() }
    }

    pub fn now_unix(&self) -> i64 {
        self.now.timestamp().as_second()
    }

    /// "21:12" today, "Mon 21:12" in the week before and tomorrow, "3 Nov" in this year, else
    /// "3 Nov 2025". In the week ahead it is "3 Nov 21:12", because "Mon" could be the last one.
    pub fn short(&self, unix: i64) -> String {
        self.write(unix, |days, same_year| match (days, same_year) {
            (0, _) => "%H:%M",
            (-1 | 1..=6, _) => "%a %H:%M",
            (-6..=-2, _) => "%-d %b %H:%M",
            (_, true) => "%-d %b",
            (_, false) => "%-d %b %Y",
        })
    }

    /// Like [`Self::short`] with seconds, for logs: "21:12:03" today, "3 Nov 21:12:03" before.
    pub fn log(&self, unix: i64) -> String {
        self.write(unix, |days, _| match days {
            0 => "%H:%M:%S",
            _ => "%-d %b %H:%M:%S",
        })
    }

    /// The day a list groups by: "Today", "Yesterday", "Mon 3 Nov".
    pub fn day(&self, unix: i64) -> String {
        match self.local(unix) {
            Some(time) => match days_between(time.date(), self.now.date()) {
                0 => "Today".to_owned(),
                1 => "Yesterday".to_owned(),
                _ => time.strftime("%a %-d %b").to_string(),
            },
            None => String::new(),
        }
    }

    /// "21:12", for rows that already stand under their day.
    pub fn time_of_day(&self, unix: i64) -> String {
        self.write(unix, |_, _| "%H:%M")
    }

    /// "Offline since 21:12", or only the word when the Hub sent no time.
    pub fn since(&self, word: &str, unix: Option<i64>) -> String {
        match unix.filter(|&unix| unix > 0) {
            Some(unix) => format!("{word} since {}", self.short(unix)),
            None => word.to_owned(),
        }
    }

    /// "just now", "5 min ago", "2 h ago", "4 d ago". Pages are drawn at least once a minute
    /// while the Hub answers, so this has no seconds.
    pub fn ago(&self, unix: i64) -> String {
        let seconds = (self.now_unix() - unix).max(0);
        match seconds {
            0..60 => "just now".to_owned(),
            60..3_600 => format!("{} min ago", seconds / 60),
            3_600..86_400 => format!("{} h ago", seconds / 3_600),
            _ => format!("{} d ago", seconds / 86_400),
        }
    }

    fn local(&self, unix: i64) -> Option<Zoned> {
        let time = Timestamp::from_second(unix).ok()?;
        Some(time.to_zoned(self.now.time_zone().clone()))
    }

    fn write(&self, unix: i64, format: impl Fn(i64, bool) -> &'static str) -> String {
        let Some(time) = self.local(unix) else {
            return String::new();
        };
        let days = days_between(time.date(), self.now.date());
        let same_year = time.year() == self.now.year();
        time.strftime(format(days, same_year)).to_string()
    }

    #[cfg(test)]
    fn at(now: &str, zone: jiff::tz::TimeZone) -> Self {
        let now: Timestamp = now.parse().expect("timestamp");
        Self {
            now: now.to_zoned(zone),
        }
    }
}

/// A time as a device writes it, such as "2026-12-22T14:05:00+11:00".
pub(crate) fn unix_time(text: &str) -> Option<i64> {
    let time: Timestamp = text.parse().ok()?;
    Some(time.as_second())
}

/// Positive when `day` is before `today`.
fn days_between(day: Date, today: Date) -> i64 {
    day.duration_until(today).as_hours() / 24
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::tz::{TimeZone, offset};

    use super::Clock;

    fn unix(time: &str) -> i64 {
        time.parse::<Timestamp>().expect("timestamp").as_second()
    }

    /// Risk: times are shown in UTC, or an event from last night looks like one from today, so
    /// a person looks for a fault at the wrong moment.
    #[test]
    fn times_are_local_and_name_the_day_when_it_is_not_today() {
        let clock = Clock::at("2026-12-22T01:00:00Z", TimeZone::fixed(offset(11)));
        for (time, expected) in [
            ("2026-12-22T00:12:00Z", "11:12"),
            ("2026-12-21T10:12:00Z", "Mon 21:12"),
            ("2026-12-22T16:00:00Z", "Wed 03:00"),
            ("2026-12-26T16:00:00Z", "27 Dec 03:00"),
            ("2026-11-03T02:00:00Z", "3 Nov"),
            ("2025-11-03T02:00:00Z", "3 Nov 2025"),
        ] {
            assert_eq!(clock.short(unix(time)), expected);
        }
        assert_eq!(clock.log(unix("2026-12-21T10:12:03Z")), "21 Dec 21:12:03");
        assert_eq!(clock.day(unix("2026-12-21T10:12:03Z")), "Yesterday");
        assert_eq!(clock.since("Offline", Some(0)), "Offline");
        assert_eq!(clock.ago(clock.now_unix() - 130), "2 min ago");
    }
}
