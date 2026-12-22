//! The audit log, the measurements of the last day and the newest log lines. They can be
//! long, so they are not in the plan: a check counts them, and the real run copies them.

use labtether_hub_core::telemetry::{GENESIS_PREV_HASH, compute_audit_entry_hash};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Plan;
use super::old_hub::{OldHub, unix};
use super::report::Section;
use super::target::Target;

const DAY: i64 = 86_400;
/// What a v3 Hub loads of its log.
const LOG_LINES: usize = 1_000;
/// The names of measurements in 2.0 and in v3.
const METRICS: [(&str, &str); 6] = [
    ("cpu_used_percent", "cpu_percent"),
    ("memory_used_percent", "memory_percent"),
    ("disk_used_percent", "disk_percent"),
    ("network_rx_bytes_per_sec", "network_rx_bytes_per_sec"),
    ("network_tx_bytes_per_sec", "network_tx_bytes_per_sec"),
    ("temperature_celsius", "temperature_celsius"),
];

/// One value a minute, which is what the graphs of v3 show.
fn measurements(now: i64) -> String {
    let names = METRICS.map(|(old, _)| format!("'{old}'")).join(", ");
    let at = unix("collected_at");
    format!(
        "SELECT asset_id, metric, {at} / 60 * 60 AS at, avg(value) AS value \
         FROM metric_samples WHERE collected_at > to_timestamp({}) \
         AND metric IN ({names}) AND value > '-Infinity' AND value < 'Infinity' \
         GROUP BY 1, 2, 3",
        now - DAY
    )
}

#[derive(Deserialize)]
struct PerDevice {
    asset_id: String,
    count: usize,
}

pub(super) async fn count(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let mut section = Section::new("Audit log");
    section.moves_many(old.count("audit_events").await?);
    plan.report.add(section);

    let mut section = Section::new("Measurements");
    let all = old.count("metric_samples").await?;
    let sql = format!(
        "SELECT asset_id, count(*) AS count FROM ({}) m GROUP BY 1",
        measurements(plan.now)
    );
    let devices: Vec<PerDevice> = old.rows(&sql).await?;
    let moving = devices
        .iter()
        .filter(|it| plan.devices.contains_key(&it.asset_id));
    section.moves_many(moving.map(|it| it.count).sum());
    if all > 0 {
        section.note(format!(
            "v3 gets the last 24 hours of CPU, memory, disk, network and temperature, one value a minute. All {all} measurements stay in 2.0."
        ));
    }
    plan.report.add(section);

    let mut section = Section::new("Logs");
    let lines = old.count("log_events").await?;
    section.moves_many(lines.min(LOG_LINES));
    section.stays_many(
        lines.saturating_sub(LOG_LINES),
        Vec::new(),
        format!("v3 gets the newest {LOG_LINES} lines. The others stay in 2.0."),
    );
    plan.report.add(section);
    Ok(())
}

#[derive(Deserialize)]
struct OldEntry {
    kind: String,
    actor: String,
    target: String,
    target_name: String,
    decision: String,
    reason: String,
    at: i64,
}

#[derive(Deserialize)]
struct Measurement {
    asset_id: String,
    metric: String,
    at: i64,
    value: f64,
}

#[derive(Deserialize)]
struct Line {
    asset_id: String,
    source: String,
    level: String,
    message: String,
    at: i64,
}

pub(super) async fn write(old: &mut OldHub, new: &mut Target, plan: &Plan) -> Result<(), String> {
    write_audit(old, new, plan).await?;

    let sql = format!("{} ORDER BY 3, 1, 2", measurements(plan.now));
    old.start_reading(&sql).await?;
    loop {
        let found: Vec<Measurement> = old.next_rows().await?;
        if found.is_empty() {
            break;
        }
        let rows: Vec<Value> = found
            .iter()
            .filter_map(|it| {
                let metric = METRICS.iter().find(|(name, _)| *name == it.metric)?.1;
                Some(json!({
                    "asset_id": plan.devices.get(&it.asset_id)?,
                    "metric": metric,
                    "value": it.value,
                    "recorded_unix": it.at,
                }))
            })
            .collect();
        new.insert("metric_points", &rows).await?;
    }

    let sql = format!(
        "SELECT * FROM (SELECT coalesce(asset_id, '') AS asset_id, source, level, message, \
         {} AS at, id FROM log_events ORDER BY timestamp DESC, id DESC LIMIT {LOG_LINES}) l \
         ORDER BY at, id",
        unix("timestamp")
    );
    let rows: Vec<Value> = old
        .rows::<Line>(&sql)
        .await?
        .into_iter()
        .map(|line| {
            json!({
                "asset_id": plan.devices.get(&line.asset_id).unwrap_or(&line.asset_id),
                "source": line.source,
                "level": level(&line.level),
                "message": line.message,
                "recorded_unix": line.at,
            })
        })
        .collect();
    new.insert("log_entries", &rows).await
}

fn level(old: &str) -> &'static str {
    match old.trim().to_ascii_lowercase().as_str() {
        "trace" => "trace",
        "debug" => "debug",
        "warn" | "warning" => "warn",
        "error" | "critical" | "fatal" => "error",
        _ => "info",
    }
}

/// Every entry of v3 holds the hash of the one before it, so they are made one after the other.
async fn write_audit(old: &mut OldHub, new: &mut Target, plan: &Plan) -> Result<(), String> {
    let sql = format!(
        "SELECT type AS kind, coalesce(actor_id, '') AS actor, coalesce(target, '') AS target, \
         coalesce(details->>'target_name', '') AS target_name, \
         coalesce(decision, '') AS decision, coalesce(reason, '') AS reason, {} AS at \
         FROM audit_events ORDER BY timestamp, id",
        unix("timestamp")
    );
    let mut chain = Chain::default();
    old.start_reading(&sql).await?;
    loop {
        let entries: Vec<OldEntry> = old.next_rows().await?;
        if entries.is_empty() {
            break;
        }
        let rows = entries.into_iter().map(|entry| {
            let details = [entry.target_name.trim(), entry.reason.trim()];
            let details: Vec<&str> = details
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect();
            let target = plan.devices.get(entry.target.trim());
            chain.entry(
                &plan.actor(&entry.actor),
                &entry.kind,
                target.map_or(entry.target.trim(), String::as_str),
                &entry.decision,
                &details.join(": "),
                entry.at,
            )
        });
        let rows: Vec<Value> = rows.collect();
        new.insert("audit_chain", &rows).await?;
    }
    let detail = "Moved from LabTether 2.0.";
    let own = chain.entry("system", "hub.imported", "", "succeeded", detail, plan.now);
    new.insert("audit_chain", &[own]).await
}

#[derive(Default)]
struct Chain {
    seq: u64,
    last_hash: Option<String>,
}

impl Chain {
    fn entry(
        &mut self,
        actor: &str,
        action: &str,
        target: &str,
        outcome: &str,
        detail: &str,
        at: i64,
    ) -> Value {
        let or = |text: &str, other: &str| {
            let text = text.trim();
            if text.is_empty() { other } else { text }.to_owned()
        };
        let (action, outcome) = (or(action, "unknown"), or(outcome, "applied"));
        self.seq += 1;
        let before = self.last_hash.take();
        let before = before.unwrap_or_else(|| GENESIS_PREV_HASH.to_owned());
        let hash = compute_audit_entry_hash(
            self.seq, actor, &action, target, &outcome, detail, at, &before,
        );
        self.last_hash = Some(hash.clone());
        json!({
            "seq": self.seq,
            "actor": actor,
            "action": action,
            "target": target,
            "outcome": outcome,
            "detail": detail,
            "created_unix": at,
            "prev_hash": before,
            "entry_hash": hash,
        })
    }
}
