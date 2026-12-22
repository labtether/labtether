//! Services that a person added, and health checks.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::Plan;
use super::old_hub::{OldHub, or_empty, unix};
use super::report::Section;

const LONGEST_URL: usize = 4_096;
const LONGEST_INTERVAL: i64 = 86_400;
/// What 2.0 waited for an answer when nothing else was set.
const WAIT_MS: i64 = 5_000;

#[derive(Deserialize)]
struct OldService {
    id: String,
    name: String,
    category: String,
    host: Option<String>,
    url: String,
    created: i64,
    updated: i64,
}

#[derive(Deserialize)]
struct OldCheck {
    id: String,
    name: String,
    kind: String,
    target: String,
    #[serde(deserialize_with = "or_empty")]
    config: Map<String, Value>,
    interval: i64,
    enabled: bool,
}

pub(super) async fn add(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let sql = format!(
        "SELECT id, name, category, host_asset_id AS host, url, {} AS created, {} AS updated \
         FROM web_services_manual ORDER BY name, id",
        unix("created_at"),
        unix("updated_at")
    );
    let mut section = Section::new("Services");
    let mut rows = Vec::new();
    for service in old.rows::<OldService>(&sql).await? {
        if !is_web_address(&service.url) {
            section.again(
                &service.name,
                "Its address is not a web address that v3 can open.",
                "Add the service on the Services page",
            );
            continue;
        }
        let host = service.host.as_deref();
        let device = host.and_then(|id| plan.devices.get(id));
        if let (Some(host), None) = (host, device) {
            section.note(format!(
                "{} loses its device {}, which does not move.",
                super::report::shown(&service.name),
                super::report::shown(plan.device_name(host))
            ));
        }
        section.moves(&service.name);
        rows.push(json!({
            "service_id": service.id,
            "name": service.name.trim(),
            "category": if service.category.trim().is_empty() { "Other" } else { service.category.trim() },
            "asset_id": device,
            "group_name": device.map_or("", String::as_str),
            "endpoint_url": service.url.trim(),
            "health_status": "unknown",
            "tags": [],
            "created_unix": service.created,
            "updated_unix": service.updated,
        }));
    }
    plan.report.add(section);
    plan.put("service_catalog", rows);
    add_checks(old, plan).await
}

/// An address that a browser and the Hub can open.
pub(super) fn is_web_address(url: &str) -> bool {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    let host = ["https://", "http://"]
        .iter()
        .find_map(|start| lower.strip_prefix(start));
    let bad = |c: char| c.is_whitespace() || c.is_control();
    host.is_some_and(|host| !host.is_empty() && !host.starts_with('/'))
        && url.len() <= LONGEST_URL
        && !url.contains(bad)
}

async fn add_checks(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let sql = "SELECT id, name, check_type AS kind, target, config, interval_seconds AS interval, \
               enabled FROM synthetic_checks ORDER BY name, id";
    let mut section = Section::new("Health checks");
    let mut rows = Vec::new();
    for check in old.rows::<OldCheck>(sql).await? {
        let target = check.target.trim();
        let target = target.strip_prefix("tcp://").unwrap_or(target);
        let known = match check.kind.as_str() {
            "http" => is_web_address(target),
            "tcp" => target.rsplit_once(':').is_some_and(|(host, port)| {
                !host.is_empty() && port.parse::<u16>().is_ok_and(|port| port > 0)
            }),
            "dns" => {
                section.stays(&check.name, "v3 has no DNS checks.");
                continue;
            }
            _ => {
                section.stays(&check.name, "v3 has no certificate checks.");
                continue;
            }
        };
        if !known {
            section.again(
                &check.name,
                "v3 cannot check its address.",
                "Add the check on the Health page",
            );
            continue;
        }
        let more: Vec<&str> = check
            .config
            .iter()
            .filter(|(key, value)| key.as_str() != "timeout_ms" && !is_nothing(value))
            .map(|(key, _)| key.as_str())
            .collect();
        if !more.is_empty() {
            section.note(format!(
                "{} loses settings that v3 does not have: {}",
                super::report::shown(&check.name),
                more.join(", ")
            ));
        }
        let wait = check.config.get("timeout_ms").and_then(Value::as_i64);
        section.moves(&check.name);
        rows.push(json!({
            "id": check.id,
            "name": check.name.trim(),
            "kind": check.kind,
            "target": target,
            "interval_secs": check.interval.clamp(1, LONGEST_INTERVAL),
            "timeout_ms": wait.unwrap_or(WAIT_MS).clamp(1, 60_000),
            "enabled": check.enabled,
        }));
    }
    plan.report.add(section);
    plan.put("synthetic_checks", rows);
    Ok(())
}

fn is_nothing(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}
