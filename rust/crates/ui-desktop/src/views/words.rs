//! Turns the Hub's codes into sentences.

use labtether_ui_state::title_case;

/// "Every day at 03:00 UTC" for "0 3 * * *". Anything less common stays as it is, because a
/// wrong sentence is worse than cron. The Hub reads these times in UTC.
pub(super) fn cron_words(cron: &str) -> String {
    describe(cron).unwrap_or_else(|| cron.to_owned())
}

/// "03:00" for a moment, in the time the Hub runs schedules in.
pub(super) fn utc_words(unix: i64) -> String {
    let minutes = unix.div_euclid(60).rem_euclid(24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn describe(cron: &str) -> Option<String> {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let [minute, hour, day, month, weekday] = fields.as_slice() else {
        return None;
    };
    if *month != "*" {
        return None;
    }
    let every = |field: &str| field.strip_prefix("*/")?.parse::<u8>().ok();
    match (*minute, *hour, *day, *weekday) {
        ("*", "*", "*", "*") => return Some("Every minute".to_owned()),
        (step, "*", "*", "*") if every(step).is_some_and(|step| step > 0 && 60 % step == 0) => {
            return Some(format!("Every {} minutes", every(step)?));
        }
        ("0", "*", "*", "*") => return Some("Every hour".to_owned()),
        ("0", step, "*", "*") if every(step).is_some_and(|step| step > 0 && 24 % step == 0) => {
            return Some(format!("Every {} hours", every(step)?));
        }
        _ => {}
    }
    let (minute, hour) = (minute.parse::<u8>().ok()?, hour.parse::<u8>().ok()?);
    let time = format!("{hour:02}:{minute:02} UTC");
    match (*day, *weekday) {
        ("*", "*") => Some(format!("Every day at {time}")),
        ("*", weekday) => Some(format!("Every {} at {time}", weekday_name(weekday)?)),
        (day, "*") => {
            let day: u8 = day.parse().ok()?;
            Some(format!("Day {day} of every month at {time}"))
        }
        _ => None,
    }
}

fn weekday_name(field: &str) -> Option<&'static str> {
    Some(match field.to_ascii_lowercase().as_str() {
        "0" | "7" | "sun" => "Sunday",
        "1" | "mon" => "Monday",
        "2" | "tue" => "Tuesday",
        "3" | "wed" => "Wednesday",
        "4" | "thu" => "Thursday",
        "5" | "fri" => "Friday",
        "6" | "sat" => "Saturday",
        "1-5" | "mon-fri" => "weekday",
        _ => return None,
    })
}

/// "Alert opened" for "alert.opened", "All alert events" for "alert.*", and "Everything" for "*".
pub(super) fn event_words(event: &str) -> String {
    let event = event.trim();
    if event == "*" {
        return "Everything".to_owned();
    }
    match event.strip_suffix(".*") {
        Some(area) => format!("All {} events", area.replace(['.', '_'], " ")),
        None => title_case(&event.replace(['.', '_'], " ")),
    }
}

#[cfg(test)]
mod tests {
    use super::cron_words;

    /// Risk: a schedule is described at the wrong time, so a person thinks a backup runs when
    /// it does not.
    #[test]
    fn only_simple_schedules_are_put_in_words() {
        for (cron, words) in [
            ("0 3 * * *", "Every day at 03:00 UTC"),
            ("30 4 * * 0", "Every Sunday at 04:30 UTC"),
            ("0 2 1 * *", "Day 1 of every month at 02:00 UTC"),
            ("*/15 * * * *", "Every 15 minutes"),
            ("0 */6 * * *", "Every 6 hours"),
            ("0 0 * * 1-5", "Every weekday at 00:00 UTC"),
            ("*/7 * * * *", "*/7 * * * *"),
            ("0 3 1 * 1", "0 3 1 * 1"),
            ("0 3 * 6 *", "0 3 * 6 *"),
            ("not cron", "not cron"),
        ] {
            assert_eq!(cron_words(cron), words);
        }
    }
}
