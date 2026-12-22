//! Times in messages, as the person who reads them sees them on a clock.

use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};

/// Writes a time as seen from `now`: "21:12" today, "Mon 21:12" within a week, else
/// "3 Nov 21:12". A Hub that runs on UTC says so, because nobody's clock does.
pub(super) fn clock_words(zone: &TimeZone, now: i64) -> impl Fn(i64) -> String + use<> {
    let zone = zone.clone();
    move |unix| {
        let at = |unix| Some(Timestamp::from_second(unix).ok()?.to_zoned(zone.clone()));
        let (Some(time), Some(today)) = (at(unix), at(now)) else {
            return String::new();
        };
        let days = time.date().duration_until(today.date()).as_hours() / 24;
        let words = time.strftime(match days {
            0 => "%H:%M",
            1..=6 => "%a %H:%M",
            _ => "%-d %b %H:%M",
        });
        let is_utc = matches!(zone.iana_name(), Some("UTC" | "Etc/UTC" | "Etc/Unknown"))
            || (zone.iana_name().is_none() && time.offset() == Offset::UTC);
        if is_utc {
            format!("{words} UTC")
        } else {
            words.to_string()
        }
    }
}

/// The time zone with this name, such as "Australia/Sydney".
pub(super) fn zone_named(name: &str) -> Option<TimeZone> {
    TimeZone::get(name.trim()).ok()
}

/// The time zone of the computer that the Hub runs on, or the one in `TZ`.
pub(super) fn hub_zone() -> TimeZone {
    TimeZone::system()
}

/// Minutes after midnight in `zone`.
pub(super) fn minutes_of_day(zone: &TimeZone, now: i64) -> Option<u16> {
    let time = Timestamp::from_second(now).ok()?.to_zoned(zone.clone());
    u16::try_from(i32::from(time.hour()) * 60 + i32::from(time.minute())).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: "offline since 10:12" sends a person in Sydney to look at the wrong hour.
    #[test]
    fn a_time_is_local_or_says_that_it_is_utc() {
        let unix = |text: &str| text.parse::<Timestamp>().expect("time").as_second();
        let now = unix("2026-12-22T10:30:00Z");
        let offline = unix("2026-12-22T10:12:00Z");
        let sydney = zone_named("Australia/Sydney").expect("known zone");
        assert_eq!(clock_words(&sydney, now)(offline), "21:12");
        assert_eq!(clock_words(&TimeZone::UTC, now)(offline), "10:12 UTC");
        let before = unix("2026-12-20T10:12:00Z");
        assert_eq!(clock_words(&sydney, now)(before), "Sun 21:12");
        assert_eq!(minutes_of_day(&sydney, now), Some(21 * 60 + 30));
        assert!(zone_named("Not/AZone").is_none());
    }
}
