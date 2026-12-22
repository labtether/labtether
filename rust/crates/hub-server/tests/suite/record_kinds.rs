//! One example of everything that a person can add, change and delete.

use serde_json::{Value, json};

pub struct Kind {
    /// Where it is added, changed and deleted.
    pub path: &'static str,
    /// Where it is listed.
    pub list: &'static str,
    /// The scope that changes it, without `:write`.
    pub area: &'static str,
    /// The audit event of a change.
    pub event: &'static str,
    pub new: Value,
    pub change: Value,
    /// A change that must be refused at the field with this name.
    pub refused: (Value, &'static str),
}

/// Everything here needs the devices nas01 and nas02.
pub fn kinds() -> Vec<Kind> {
    let step = |target: &str| json!({"name": "", "target": target, "command": "uptime\nid"});
    vec![
        Kind {
            path: "/api/v2/actions",
            list: "/api/v2/actions",
            area: "actions",
            event: "action.update",
            new: json!({"name": "Patch", "description": "", "steps": [step("nas01")]}),
            change: json!({"name": "Patch all", "steps": [step("nas01"), step("nas02")]}),
            refused: (json!({"steps": [step("nas09")]}), "steps"),
        },
        Kind {
            path: "/api/v2/schedules",
            list: "/api/v2/schedules",
            area: "schedules",
            event: "schedule.update",
            new: json!({"name": "Nightly", "cron_expr": "0 3 * * *", "command": "uptime",
                "targets": ["nas01"], "enabled": true}),
            change: json!({"cron_expr": "30 4 * * 1", "targets": ["nas02"]}),
            refused: (json!({"cron_expr": "0 25 * * *"}), "cron_expr"),
        },
        Kind {
            path: "/api/v2/webhooks",
            list: "/api/v2/webhooks",
            area: "webhooks",
            event: "webhook.update",
            new: json!({"name": "Chat", "url": "https://hooks.example.test/a",
                "events": ["alert.*"], "make_secret": true}),
            change: json!({"url": "https://hooks.example.test/b", "events": ["*"]}),
            refused: (json!({"url": "ftp://hooks.example.test"}), "url"),
        },
        Kind {
            path: "/api/v2/web-services",
            list: "/api/v2/web-services",
            area: "web-services",
            event: "service.update",
            new: json!({"id": "", "name": "Photos", "category": "Media", "status": "",
                "host_asset_id": "nas01", "url": "https://photos.example.test"}),
            change: json!({"name": "Pictures", "host_asset_id": "nas02"}),
            refused: (json!({"host_asset_id": "nas09"}), "host_asset_id"),
        },
        Kind {
            path: "/api/v2/synthetic-checks",
            list: "/api/v2/synthetic-checks",
            area: "services",
            event: "check.update",
            new: json!({"id": "", "name": "SSH", "check_type": "tcp", "target": "nas01:22",
                "interval_seconds": 60, "enabled": true}),
            change: json!({"check_type": "http", "target": "http://nas01/", "enabled": false}),
            refused: (json!({"target": "nas01"}), "target"),
        },
        Kind {
            path: "/api/v2/alerts/rules",
            list: "/api/v2/alerts/rules",
            area: "alerts",
            event: "alert.rule.updated",
            new: json!({"name": "High CPU", "metric": "cpu_percent", "threshold": 90.0,
                "for_secs": 300}),
            change: json!({"threshold": 80.0, "for_secs": 600, "asset_id": "nas02",
                "severity": "critical"}),
            refused: (json!({"threshold": 140.0}), "threshold"),
        },
        Kind {
            path: "/api/v2/topology/edges",
            list: "/api/v2/edges",
            area: "topology",
            event: "topology.edge.update",
            new: json!({"source_asset_id": "nas01", "target_asset_id": "nas02",
                "relationship_type": "depends_on"}),
            change: json!({"relationship_type": "replicates_to"}),
            refused: (json!({"target_asset_id": "nas09"}), "target_asset_id"),
        },
    ]
}

/// The change with the version of the record that it was made on. A connection has none.
pub fn on_version(record: &Value, change: &Value) -> Value {
    let mut change = change.clone();
    if let Some(version) = record.get("version") {
        change["version"] = version.clone();
    }
    change
}

/// Whether `record` holds everything in `change`, apart from how a step was written.
pub fn holds(record: &Value, change: &Value) -> bool {
    let fields = change.as_object().expect("an object").iter();
    let mut fields = fields.filter(|(name, _)| *name != "steps");
    fields.all(|(name, value)| record[name] == *value)
}
