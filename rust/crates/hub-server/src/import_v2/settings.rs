//! Settings that v3 also has.

use serde::Deserialize;
use serde_json::json;

use super::Plan;
use super::old_hub::OldHub;
use super::report::Section;

const POLL_SECONDS: &str = "console.poll_interval_seconds";
const RETENTION_DAYS: &str = "storage.retention_days";

#[derive(Deserialize)]
struct OldSetting {
    key: String,
    value: String,
}

#[derive(Deserialize)]
struct Retention {
    logs: String,
    metrics: String,
}

pub(super) async fn add(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let mut section = Section::new("Settings");
    let mut rows = Vec::new();
    let row = |key: &str, value: i64| {
        json!({
            "setting_key": key,
            "value_type": "integer",
            "value_json": value,
            "source": "ui",
            "updated_by": "import",
            "updated_unix": plan.now,
        })
    };
    let settings = "SELECT key, value FROM runtime_settings ORDER BY key";
    for setting in old.rows::<OldSetting>(settings).await? {
        let seconds = setting.value.trim().parse::<i64>().ok();
        match seconds.filter(|seconds| setting.key == POLL_SECONDS && (2..=120).contains(seconds)) {
            Some(seconds) => {
                section.moves(&format!("refresh every {seconds} seconds"));
                rows.push(row(POLL_SECONDS, seconds));
            }
            None => section.stays(&setting.key, "v3 does not have these settings."),
        }
    }
    let retention =
        "SELECT logs_window AS logs, metrics_window AS metrics FROM retention_settings LIMIT 1";
    let retention: Vec<Retention> = old.rows(retention).await?;
    if let Some(kept) = retention.first() {
        // v3 has one time for both, so nothing is deleted earlier than before.
        let days = days(&kept.logs)
            .into_iter()
            .chain(days(&kept.metrics))
            .max();
        if days.is_none() {
            section.stays(
                "how long history is kept",
                "v3 counts it in days. Set it under Settings.",
            );
        }
        if let Some(days) = days {
            section.moves(&format!("keep history for {days} days"));
            rows.push(row(RETENTION_DAYS, days));
            section.note(format!(
                "2.0 kept logs for {} and measurements for {}. v3 has one time for both.",
                kept.logs, kept.metrics
            ));
        }
    }
    plan.report.add(section);
    plan.put("runtime_settings", rows);
    Ok(())
}

/// Whole days of a time such as `30d`, `2w` or `36h`, rounded up.
fn days(window: &str) -> Option<i64> {
    let window = window.trim().to_ascii_lowercase();
    let count = |unit: char| window.strip_suffix(unit)?.trim().parse::<i64>().ok();
    let days = match (count('w'), count('d')) {
        (Some(weeks), _) => weeks.checked_mul(7)?,
        (None, Some(days)) => days,
        // Go writes hours as 36h0m0s.
        _ => {
            (window
                .split('h')
                .next()?
                .parse::<i64>()
                .ok()?
                .checked_add(23)?)
                / 24
        }
    };
    (days > 0).then(|| days.min(3_650))
}

#[cfg(test)]
mod tests {
    use super::days;

    /// Risk: v3 reads a time wrong and deletes history that 2.0 would have kept.
    #[test]
    fn reads_every_way_2_0_writes_a_time() {
        for (window, expected) in [
            ("30d", Some(30)),
            ("2w", Some(14)),
            ("36h0m0s", Some(2)),
            ("168h", Some(7)),
            ("9999d", Some(3_650)),
            ("0d", None),
            ("soon", None),
        ] {
            assert_eq!(days(window), expected, "{window}");
        }
    }
}
