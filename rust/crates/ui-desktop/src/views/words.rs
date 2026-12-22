//! Turns the Hub's codes into sentences.

use labtether_ui_state::title_case;

/// "Every day at 03:00 UTC" for "0 3 * * *". Anything less common stays as it is, because a
/// wrong sentence is worse than cron. The Hub reads these times in UTC.
pub(super) fn cron_words(cron: &str) -> String {
    describe(cron).unwrap_or_else(|| cron.to_owned())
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

/// "Alert opened" for "alert.opened", and "Everything" for "*".
pub(super) fn event_words(event: &str) -> String {
    match event.trim() {
        "*" => "Everything".to_owned(),
        event => title_case(&event.replace(['.', '_'], " ")),
    }
}

/// One line of the audit log, such as "alice acknowledged the alert on nas01".
pub(super) fn audit_sentence(event: &str, actor: &str, target: &str) -> String {
    let who = if actor.is_empty() { "The Hub" } else { actor };
    let on = |words: &str| {
        if target.is_empty() {
            words.to_owned()
        } else {
            format!("{words} on {target}")
        }
    };
    let did = |words: &str| format!("{who} {words} {target}").trim_end().to_owned();
    match event {
        "alert.opened" => on("Alert opened"),
        "alert.resolved" => on("Alert resolved"),
        "alert.ack" => on(&format!("{who} acknowledged the alert")),
        "alert.rule.created" => did("added the alert rule"),
        "alert.silence.created" => did("silenced"),
        "action.run" => did("ran"),
        "schedule.fired" => did("started the schedule"),
        "auth.user.created" => did("added the user"),
        "api_key.created" => did("created the API key"),
        "api_key.deleted" => did("revoked the API key"),
        // The Hub adds events over time. Its own words are better than none.
        _ => format!("{}{}", on(&event_words(event)), by(actor)),
    }
}

fn by(actor: &str) -> String {
    if actor.is_empty() {
        String::new()
    } else {
        format!(" by {actor}")
    }
}

#[cfg(test)]
mod tests {
    use super::{audit_sentence, cron_words, event_words};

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

    /// Risk: the audit log hides who did something, or shows only an internal code.
    #[test]
    fn audit_lines_name_the_person_and_the_target() {
        assert_eq!(
            audit_sentence("alert.ack", "alice", "nas01"),
            "alice acknowledged the alert on nas01"
        );
        assert_eq!(
            audit_sentence("backup.export", "alice", ""),
            "Backup export by alice"
        );
        assert_eq!(event_words("alert.opened"), "Alert opened");
    }
}
