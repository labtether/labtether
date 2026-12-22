//! Alert rules and silences.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::Plan;
use super::old_hub::{OldHub, or_empty, unix};
use super::report::{Section, shown};

const LONGEST_WAIT: i64 = 86_400;

#[derive(Deserialize)]
struct OldRule {
    id: String,
    name: String,
    status: String,
    kind: String,
    severity: String,
    scope: String,
    window: i64,
    #[serde(deserialize_with = "or_empty")]
    condition: Map<String, Value>,
    #[serde(deserialize_with = "or_empty")]
    labels: BTreeMap<String, Value>,
    created: i64,
    updated: i64,
}

#[derive(Deserialize)]
struct OldTarget {
    rule_id: String,
    asset_id: Option<String>,
    group_id: Option<String>,
}

#[derive(Deserialize)]
struct OldSilence {
    id: String,
    #[serde(deserialize_with = "or_empty")]
    matchers: BTreeMap<String, Value>,
    reason: String,
    created_by: String,
    starts: i64,
    ends: i64,
}

/// What v3 watches for one rule.
#[derive(Debug, PartialEq)]
struct Condition {
    metric: &'static str,
    comparator: &'static str,
    threshold: f64,
    for_secs: i64,
}

/// `Err` says why v3 cannot watch this.
fn condition(kind: &str, given: &Map<String, Value>, window: i64) -> Result<Condition, String> {
    match kind {
        "metric_threshold" => {}
        "heartbeat_stale" => {
            return Err(
                "v3 opens an alert for every device that goes offline, without a rule.".to_owned(),
            );
        }
        "metric_deadman" => return Err("v3 has no rules for missing measurements.".to_owned()),
        "log_pattern" => return Err("v3 has no rules for log lines.".to_owned()),
        "synthetic_check" => return Err("v3 has no rules for health checks.".to_owned()),
        _ => return Err("v3 has no rules that combine other rules.".to_owned()),
    }
    let text = |field: &str| {
        given
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
    };
    let metric = match text("metric") {
        "cpu_used_percent" => "cpu_percent",
        "memory_used_percent" => "memory_percent",
        "disk_used_percent" => "disk_percent",
        _ => return Err("v3 has rules for CPU, memory and disk use only.".to_owned()),
    };
    let comparator = match text("operator") {
        "" | ">" => "gt",
        ">=" => "gte",
        "<" => "lt",
        "<=" => "lte",
        "==" => "eq",
        _ => return Err("v3 cannot compare this way.".to_owned()),
    };
    let threshold = given.get("value").or_else(|| given.get("threshold"));
    let threshold = threshold
        .and_then(Value::as_f64)
        .filter(|value| (0.0..=100.0).contains(value));
    let threshold = threshold.ok_or("Its limit is not a percentage from 0 to 100.")?;
    let above = comparator.starts_with('g');
    // The highest value of a period is over the limit as soon as one value is.
    let at_once = match text("aggregate") {
        "max" => above,
        "min" => !above,
        "" | "avg" | "last" => false,
        _ => return Err("v3 cannot add measurements up.".to_owned()),
    };
    Ok(Condition {
        metric,
        comparator,
        threshold,
        for_secs: if at_once {
            0
        } else {
            window.clamp(0, LONGEST_WAIT)
        },
    })
}

fn severity(old: &str) -> &'static str {
    match old {
        "critical" => "critical",
        "high" | "medium" => "warning",
        _ => "info",
    }
}

/// A rule of the old Hub and what became of it.
struct Moved {
    old_id: String,
    labels: BTreeMap<String, Value>,
    /// ID and device of each new rule.
    rules: Vec<(String, Option<String>)>,
}

pub(super) async fn add(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let sql = format!(
        "SELECT id, name, status, kind, severity, target_scope AS scope, \
         window_seconds AS window, condition, labels, {} AS created, {} AS updated \
         FROM alert_rules ORDER BY name, id",
        unix("created_at"),
        unix("updated_at")
    );
    let targets = "SELECT rule_id, asset_id, to_jsonb(t)->>'group_id' AS group_id \
                   FROM alert_rule_targets t ORDER BY created_at, id";
    let rules: Vec<OldRule> = old.rows(&sql).await?;
    let targets: Vec<OldTarget> = old.rows(targets).await?;
    let mut section = Section::new("Alert rules");
    let (mut rows, mut moved) = (Vec::new(), Vec::new());
    for rule in rules {
        let condition = match condition(&rule.kind, &rule.condition, rule.window) {
            Ok(condition) => condition,
            Err(why) => {
                section.stays(&rule.name, why);
                continue;
            }
        };
        let scopes = match scopes(plan, &rule, &targets, &mut section) {
            Ok(scopes) => scopes,
            Err(why) => {
                section.stays(&rule.name, why);
                continue;
            }
        };
        section.moves(&rule.name);
        if condition.for_secs > 0 {
            section.note("2.0 compared the average of a period with the limit. v3 opens the alert when the value stays over the limit for that long.");
        }
        if scopes.len() > 1 {
            section.note(format!(
                "{} becomes {} rules, one for each device, because a rule in v3 is for one device or for all.",
                shown(&rule.name),
                scopes.len()
            ));
        }
        let mut made = Vec::new();
        for (index, scope) in scopes.iter().enumerate() {
            let id = if index == 0 {
                rule.id.clone()
            } else {
                format!("{}-{}", rule.id, index + 1)
            };
            let name = match scope {
                Some((_, device)) if scopes.len() > 1 => format!("{} ({device})", rule.name.trim()),
                _ => rule.name.trim().to_owned(),
            };
            let device = scope.as_ref().map(|(id, _)| id.clone());
            rows.push(json!({
                "id": id,
                "name": name,
                "metric": condition.metric,
                "comparator": condition.comparator,
                "threshold": condition.threshold,
                "for_secs": condition.for_secs,
                "severity": severity(&rule.severity),
                "scope_asset_id": device,
                "enabled": rule.status == "active",
                "created_unix": rule.created,
                "updated_unix": rule.updated,
            }));
            made.push((id, device));
        }
        moved.push(Moved {
            old_id: rule.id,
            labels: rule.labels,
            rules: made,
        });
    }
    if !moved.is_empty() {
        section.note("v3 has the severities critical, warning and info: high and medium become warning, low becomes info.");
    }
    plan.report.add(section);
    plan.put("alert_rules", rows);
    add_silences(old, plan, &moved).await
}

type Scope = Option<(String, String)>;

/// The devices of a rule with their names, or one empty scope for all devices.
fn scopes(
    plan: &Plan,
    rule: &OldRule,
    targets: &[OldTarget],
    section: &mut Section,
) -> Result<Vec<Scope>, String> {
    if rule.scope == "global" {
        return Ok(vec![None]);
    }
    let mut devices = BTreeSet::new();
    for target in targets.iter().filter(|target| target.rule_id == rule.id) {
        match (&target.asset_id, &target.group_id) {
            (Some(device), _) => {
                devices.insert(device.as_str());
            }
            (None, Some(group)) => {
                let group = plan.groups.get(group);
                devices.extend(
                    group
                        .into_iter()
                        .flat_map(|group| &group.devices)
                        .map(String::as_str),
                );
                section.note(format!(
                    "{} was for a group. In v3 it is for the devices that are in the group now.",
                    shown(&rule.name)
                ));
            }
            (None, None) => {
                return Err(
                    "It chooses its devices by their properties, which v3 cannot do.".to_owned(),
                );
            }
        }
    }
    let (known, lost): (Vec<&str>, Vec<&str>) = devices
        .into_iter()
        .partition(|id| plan.devices.contains_key(*id));
    if known.is_empty() {
        return Err("None of its devices move.".to_owned());
    }
    if !lost.is_empty() {
        let lost: Vec<String> = lost.iter().map(|id| shown(plan.device_name(id))).collect();
        section.note(format!(
            "{} no longer covers {}, which do not move.",
            shown(&rule.name),
            lost.join(", ")
        ));
    }
    let scope = |id: &str| Some((plan.devices[id].clone(), plan.device_name(id).to_owned()));
    Ok(known.into_iter().map(scope).collect())
}

async fn add_silences(old: &mut OldHub, plan: &mut Plan, moved: &[Moved]) -> Result<(), String> {
    let sql = format!(
        "SELECT id, matchers, reason, created_by, {} AS starts, {} AS ends \
         FROM alert_silences ORDER BY starts_at, id",
        unix("starts_at"),
        unix("ends_at")
    );
    let mut section = Section::new("Silences");
    let mut rows = Vec::new();
    for silence in old.rows::<OldSilence>(&sql).await? {
        if silence.ends <= plan.now {
            section.stays_many(1, Vec::new(), "They have ended.");
            continue;
        }
        let name = if silence.reason.trim().is_empty() {
            "without a reason"
        } else {
            silence.reason.trim()
        };
        let covered = match covered(plan, &silence.matchers, moved) {
            Ok(covered) => covered,
            Err(why) => {
                section.stays(name, why);
                continue;
            }
        };
        section.moves(name);
        for (index, (device, rule)) in covered.into_iter().enumerate() {
            let id = if index == 0 {
                silence.id.clone()
            } else {
                format!("{}-{}", silence.id, index + 1)
            };
            rows.push(json!({
                "id": id,
                "asset_id": device,
                "rule_id": rule,
                "reason": silence.reason,
                "starts_unix": silence.starts,
                "ends_unix": silence.ends.max(silence.starts + 1),
                "created_by": plan.actor(&silence.created_by),
                "cancelled": false,
            }));
        }
    }
    plan.report.add(section);
    plan.put("alert_silences", rows);
    Ok(())
}

type Covered = (Option<String>, Option<String>);

/// The device and rule of every new silence that together cover what the old one did.
fn covered(
    plan: &Plan,
    matchers: &BTreeMap<String, Value>,
    moved: &[Moved],
) -> Result<Vec<Covered>, String> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let device = match matchers.get("asset_id").map(text) {
        None => None,
        Some(id) => Some(
            plan.devices
                .get(&id)
                .ok_or("Its device does not move.")?
                .clone(),
        ),
    };
    let about_rules = matchers.keys().any(|key| key != "asset_id");
    if !about_rules {
        return match device {
            Some(_) => Ok(vec![(device, None)]),
            None => Err("It does not say what it silences.".to_owned()),
        };
    }
    let fits = |rule: &&Moved| {
        matchers.iter().all(|(key, want)| match key.as_str() {
            "asset_id" => true,
            "rule_id" => text(want) == rule.old_id,
            label => rule.labels.get(label) == Some(want),
        })
    };
    let covered: Vec<Covered> = moved
        .iter()
        .filter(fits)
        .flat_map(|rule| &rule.rules)
        .filter(|(_, scope)| scope.is_none() || device.is_none() || *scope == device)
        .map(|(id, _)| (device.clone(), Some(id.clone())))
        .collect();
    if covered.is_empty() {
        return Err("Its alert rule does not move.".to_owned());
    }
    Ok(covered)
}

#[cfg(test)]
mod tests {
    use super::{Condition, condition};
    use serde_json::json;

    /// Risk: a moved rule watches something else than before, so an alert never comes.
    #[test]
    fn a_threshold_keeps_its_meaning() {
        let read =
            |kind: &str, given: serde_json::Value| condition(kind, given.as_object().unwrap(), 300);
        let average = json!({"metric": "cpu_used_percent", "operator": ">=", "value": 90, "aggregate": "avg"});
        let expected = Condition {
            metric: "cpu_percent",
            comparator: "gte",
            threshold: 90.0,
            for_secs: 300,
        };
        assert_eq!(read("metric_threshold", average), Ok(expected));
        let peak = json!({"metric": "disk_used_percent", "threshold": 80.5, "aggregate": "max"});
        let expected = Condition {
            metric: "disk_percent",
            comparator: "gt",
            threshold: 80.5,
            for_secs: 0,
        };
        assert_eq!(read("metric_threshold", peak), Ok(expected));
        for (kind, given) in [
            (
                "metric_threshold",
                json!({"metric": "network_rx_bytes_per_sec", "value": 5}),
            ),
            (
                "metric_threshold",
                json!({"metric": "cpu_used_percent", "value": 500}),
            ),
            (
                "metric_threshold",
                json!({"metric": "cpu_used_percent", "value": 5, "operator": "!="}),
            ),
            ("log_pattern", json!({"pattern": "error"})),
        ] {
            assert!(read(kind, given).is_err());
        }
    }
}
