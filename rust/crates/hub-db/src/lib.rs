//! Schema migrations, snapshot backup/restore, and persistence backends for the Rust hub.

mod backup;
pub mod cli_migrate;
mod db_pool;
mod migrations;
pub mod pg_alerting;
pub mod pg_auth;
mod pg_auth_rows;
pub mod pg_automation;
pub mod pg_automation_runs;
mod pg_backup;
pub mod pg_connections;
pub mod pg_consoles;
pub mod pg_container_swaps;
pub mod pg_device_credentials;
pub mod pg_device_removal;
pub mod pg_docker_hosts;
pub mod pg_docker_registries;
pub mod pg_groups;
mod pg_groups_rows;
mod pg_hold;
pub mod pg_incidents;
mod pg_instance_lock;
pub mod pg_live_activities;
pub mod pg_notifications;
pub mod pg_record_edits;
pub mod pg_recordings;
pub mod pg_secrets;
mod pg_secrets_rows;
pub mod pg_sign_in;
pub mod pg_telemetry_ops;
#[doc(hidden)]
pub mod pg_test_db;
mod postgres;
mod sqlite;
mod sqlite_backup;
mod sqlite_lock;
mod store;

pub use backup::{
    ALL_BACKUP_TABLES, HubSnapshot, SNAPSHOT_FORMAT_VERSION, SNAPSHOT_FORMAT_VERSION_V1,
};
pub use db_pool::{
    DEFAULT_SQLITE_FILENAME, DatabaseTarget, DbHold, DbPool, InstanceLock, PersistentStore,
    default_sqlite_url, is_sqlite_url, resolve_database_target,
};
pub use migrations::{MIGRATIONS, Migration, MigrationError, plan_migrations};
pub use pg_hold::PgHold;
pub use pg_instance_lock::{HUB_INSTANCE_LOCK_KEY, InstanceLockError, PgInstanceLock};
pub use postgres::{
    ACQUIRE_TIMEOUT, IDLE_IN_TX_TIMEOUT_MS, IDLE_PING_THRESHOLD, PostgresStore,
    STATEMENT_TIMEOUT_MS, build_pool_options, parse_connect_options,
};
pub use sqlite::{SqliteStore, parse_sqlite_connect_options, sqlite_file_path};
pub use sqlite_backup::{insert_json_rows_sqlite, realign_sqlite_sequences};
pub use sqlite_lock::{SqliteHold, SqliteInstanceLock};
pub use store::{
    HubStore, MemoryStore, NEVER_SEEN, StoreError, StoreFuture, StoredAlert, StoredAsset, unix_now,
};
