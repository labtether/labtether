//! Deterministic 5-field UTC cron expression parser and calendar math.

use super::AutomationError;

pub const MAX_CRON_EXPRESSION_LENGTH: usize = 256;
const MAX_SEARCH_YEARS: i64 = 400;
const MAX_SEARCH_STEPS: usize = 50_000;

/// Parsed 5-field UTC cron expression (`minute hour day_of_month month day_of_week`).
///
/// Supports `*`, `*/n`, single values, inclusive ranges (`a-b`), stepped ranges (`a-b/n`),
/// stepped starts (`a/n`), and comma-separated lists. Day-of-week treats `0` and `7` as Sunday.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronExpr {
    minutes: u64,
    hours: u64,
    days_of_month: u64,
    months: u64,
    days_of_week: u64,
    dom_is_wildcard: bool,
    dow_is_wildcard: bool,
}

impl CronExpr {
    pub fn parse(raw: &str) -> Result<Self, AutomationError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(AutomationError::InvalidSchedule(
                "cron expression is required".to_owned(),
            ));
        }
        if trimmed.len() > MAX_CRON_EXPRESSION_LENGTH {
            return Err(AutomationError::InvalidSchedule(format!(
                "cron expression exceeds {MAX_CRON_EXPRESSION_LENGTH} bytes"
            )));
        }
        if trimmed.starts_with('@') {
            return Err(AutomationError::InvalidSchedule(
                "use five-field cron syntax or IntervalSecs".to_owned(),
            ));
        }

        let fields: Vec<&str> = trimmed.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(AutomationError::InvalidSchedule(
                "cron expression must have exactly 5 fields".to_owned(),
            ));
        }

        let minutes = parse_field(fields[0], 0, 59, false)?;
        let hours = parse_field(fields[1], 0, 23, false)?;
        let days_of_month = parse_field(fields[2], 1, 31, false)?;
        let months = parse_field(fields[3], 1, 12, false)?;
        let days_of_week = parse_field(fields[4], 0, 7, true)?;

        Ok(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
            dom_is_wildcard: fields[2] == "*",
            dow_is_wildcard: fields[4] == "*",
        })
    }

    /// Returns the next matching UTC Unix timestamp strictly after `after_unix`.
    pub fn next_run_unix(&self, after_unix: i64) -> Result<i64, AutomationError> {
        if after_unix < 0 {
            return Err(AutomationError::InvalidSchedule(
                "reference timestamp must be non-negative".to_owned(),
            ));
        }
        let next_minute_unix = (after_unix / 60)
            .checked_add(1)
            .and_then(|m| m.checked_mul(60))
            .ok_or_else(|| {
                AutomationError::InvalidSchedule("reference timestamp overflowed".to_owned())
            })?;

        let days_since_epoch = next_minute_unix.div_euclid(86_400);
        let secs_in_day = next_minute_unix.rem_euclid(86_400);
        let (mut year, mut month, mut day) = civil_from_days(days_since_epoch);
        let mut hour = (secs_in_day / 3_600) as u32;
        let mut minute = ((secs_in_day % 3_600) / 60) as u32;
        let max_year = year.saturating_add(MAX_SEARCH_YEARS);

        for _ in 0..MAX_SEARCH_STEPS {
            if year > max_year {
                break;
            }
            if !bit_set(self.months, month) {
                month += 1;
                if month > 12 {
                    month = 1;
                    year += 1;
                }
                day = 1;
                hour = 0;
                minute = 0;
                continue;
            }
            let dim = days_in_month(year, month);
            if day > dim {
                day = 1;
                month += 1;
                if month > 12 {
                    month = 1;
                    year += 1;
                }
                hour = 0;
                minute = 0;
                continue;
            }
            let day_epoch = days_from_civil(year, month, day);
            let dow = (day_epoch + 4).rem_euclid(7) as u32;
            if !self.matches_day(day, dow) {
                day += 1;
                hour = 0;
                minute = 0;
                continue;
            }
            if !bit_set(self.hours, hour) {
                hour += 1;
                minute = 0;
                if hour >= 24 {
                    hour = 0;
                    day += 1;
                }
                continue;
            }
            if !bit_set(self.minutes, minute) {
                minute += 1;
                if minute >= 60 {
                    minute = 0;
                    hour += 1;
                    if hour >= 24 {
                        hour = 0;
                        day += 1;
                    }
                }
                continue;
            }
            let result = day_epoch
                .checked_mul(86_400)
                .and_then(|d| d.checked_add(i64::from(hour) * 3_600 + i64::from(minute) * 60))
                .ok_or_else(|| {
                    AutomationError::InvalidSchedule("next run timestamp overflowed".to_owned())
                })?;
            return Ok(result);
        }

        Err(AutomationError::InvalidSchedule(
            "cron expression has no future occurrence".to_owned(),
        ))
    }

    fn matches_day(&self, day: u32, dow: u32) -> bool {
        let dom_ok = bit_set(self.days_of_month, day);
        let dow_ok = bit_set(self.days_of_week, dow);
        if !self.dom_is_wildcard && !self.dow_is_wildcard {
            dom_ok || dow_ok
        } else {
            dom_ok && dow_ok
        }
    }
}

fn bit_set(mask: u64, value: u32) -> bool {
    (mask & (1_u64 << value)) != 0
}

fn parse_field(field: &str, min: u32, max: u32, is_dow: bool) -> Result<u64, AutomationError> {
    let mut mask = 0_u64;
    for part in field.split(',') {
        if part.is_empty() {
            return Err(AutomationError::InvalidSchedule(format!(
                "empty item in cron field {field:?}"
            )));
        }
        let (range_part, step) = match part.split_once('/') {
            Some((lhs, rhs)) => {
                if rhs.is_empty() || rhs.contains('/') {
                    return Err(AutomationError::InvalidSchedule(format!(
                        "invalid step in cron field {field:?}"
                    )));
                }
                let step = parse_u32(rhs, field)?;
                if step == 0 || step > max {
                    return Err(AutomationError::InvalidSchedule(format!(
                        "step {step} out of range in cron field {field:?}"
                    )));
                }
                (lhs, step)
            }
            None => (part, 1),
        };

        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((lo_s, hi_s)) = range_part.split_once('-') {
            if hi_s.contains('-') {
                return Err(AutomationError::InvalidSchedule(format!(
                    "invalid range in cron field {field:?}"
                )));
            }
            let lo = parse_u32(lo_s, field)?;
            let hi = parse_u32(hi_s, field)?;
            if lo < min || hi > max || lo > hi {
                return Err(AutomationError::InvalidSchedule(format!(
                    "range {lo}-{hi} out of bounds in cron field {field:?}"
                )));
            }
            (lo, hi)
        } else {
            let val = parse_u32(range_part, field)?;
            if val < min || val > max {
                return Err(AutomationError::InvalidSchedule(format!(
                    "value {val} out of bounds in cron field {field:?}"
                )));
            }
            if step == 1 { (val, val) } else { (val, max) }
        };

        let mut cur = start;
        while cur <= end {
            let bit = if is_dow && cur == 7 { 0 } else { cur };
            mask |= 1_u64 << bit;
            cur = cur.saturating_add(step);
        }
    }
    if mask == 0 {
        return Err(AutomationError::InvalidSchedule(format!(
            "empty cron field {field:?}"
        )));
    }
    Ok(mask)
}

fn parse_u32(raw: &str, field: &str) -> Result<u32, AutomationError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AutomationError::InvalidSchedule(format!(
            "invalid number {raw:?} in cron field {field:?}"
        )));
    }
    raw.parse::<u32>()
        .map_err(|_| AutomationError::InvalidSchedule(format!("number overflow in {field:?}")))
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

pub(super) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(m);
    let d = u64::from(d);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[cfg(test)]
mod tests {
    use super::{CronExpr, MAX_CRON_EXPRESSION_LENGTH, days_from_civil};

    fn utc(year: i64, month: u32, day: u32, hour: i64, minute: i64, sec: i64) -> i64 {
        days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + sec
    }

    /// Risk: inaccurate cron math skips runs, fires early, or mishandles leap years.
    #[test]
    fn computes_deterministic_cron_next_run_times() {
        assert_eq!(utc(2026, 1, 1, 0, 0, 0), 1_767_225_600);
        let base = utc(2026, 7, 14, 3, 12, 45);
        assert_eq!(
            CronExpr::parse("*/15 * * * *")
                .unwrap()
                .next_run_unix(base)
                .unwrap(),
            utc(2026, 7, 14, 3, 15, 0)
        );
        assert_eq!(
            CronExpr::parse("5,30 9-11 * * 1-5")
                .unwrap()
                .next_run_unix(utc(2026, 7, 14, 9, 5, 0))
                .unwrap(),
            utc(2026, 7, 14, 9, 30, 0)
        );
        // 2096-02-29 skips non-leap century year 2100 and lands on 2104-02-29.
        assert_eq!(
            CronExpr::parse("0 0 29 2 *")
                .unwrap()
                .next_run_unix(utc(2096, 2, 29, 0, 0, 0))
                .unwrap(),
            utc(2104, 2, 29, 0, 0, 0)
        );
        // Sunday as 7 matches Sunday as 0 (2026-07-19 is Sunday).
        assert_eq!(
            CronExpr::parse("0 8 * * 7")
                .unwrap()
                .next_run_unix(utc(2026, 7, 14, 12, 0, 0))
                .unwrap(),
            utc(2026, 7, 19, 8, 0, 0)
        );
    }

    /// Risk: malformed or impossible cron expressions could panic or hang the scheduler loop.
    #[test]
    fn rejects_invalid_and_unsatisfiable_cron_expressions() {
        let now = utc(2026, 7, 14, 3, 0, 0);
        let oversized = "*".repeat(MAX_CRON_EXPRESSION_LENGTH + 1);
        for bad in [
            "",
            "* * * * * *",
            "*/0 * * * *",
            "60 * * * *",
            "0 24 * * *",
            "10-5 * * * *",
            "0 0 31 2 *",
            "@every 30s",
            oversized.as_str(),
        ] {
            let res = CronExpr::parse(bad).and_then(|expr| expr.next_run_unix(now));
            assert!(res.is_err(), "expected cron rejection for {bad:?}");
        }
    }
}
