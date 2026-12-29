//! Consolidated core PostgreSQL integration suite (migrations, auth, secrets).

#[path = "pg_suite/core_roundtrip.rs"]
mod core_roundtrip;

#[path = "pg_suite/auth_roundtrip.rs"]
mod auth_roundtrip;

#[path = "pg_suite/secrets_roundtrip.rs"]
mod secrets_roundtrip;

#[path = "pg_suite/sqlite_core_roundtrip.rs"]
mod sqlite_core_roundtrip;
