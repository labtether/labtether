//! Consolidated domain PostgreSQL integration suite (groups, alerting, automation, telemetry/ops).

#[path = "pg_suite/groups_roundtrip.rs"]
mod groups_roundtrip;

#[path = "pg_suite/alerting_roundtrip.rs"]
mod alerting_roundtrip;

#[path = "pg_suite/automation_roundtrip.rs"]
mod automation_roundtrip;

#[path = "pg_suite/telemetry_ops_roundtrip.rs"]
mod telemetry_ops_roundtrip;

#[path = "pg_suite/sqlite_domains_roundtrip.rs"]
mod sqlite_domains_roundtrip;

#[path = "pg_suite/sqlite_ops_roundtrip.rs"]
mod sqlite_ops_roundtrip;
