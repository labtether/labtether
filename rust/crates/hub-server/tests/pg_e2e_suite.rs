//! Consolidated live PostgreSQL and full v3 end-to-end integration suite.

#[path = "suite/pki.rs"]
mod pki;

#[path = "suite/full_v3_e2e.rs"]
mod full_v3_e2e;

#[path = "suite/pg_restart_persistence.rs"]
mod pg_restart_persistence;

#[path = "suite/pg_backup_restore.rs"]
mod pg_backup_restore;

#[path = "suite/http.rs"]
mod http_calls;

#[path = "suite/pg_access_restart.rs"]
mod pg_access_restart;

#[path = "suite/fake_docker.rs"]
mod fake_docker;

#[path = "suite/pg_docker_hosts.rs"]
mod pg_docker_hosts;

#[path = "suite/fake_servers.rs"]
#[expect(dead_code, reason = "the tests of the API need more of the servers")]
mod fake_servers;

#[path = "suite/pg_connections.rs"]
mod pg_connections;

#[path = "suite/pg_restore_route.rs"]
mod pg_restore_route;

#[path = "suite/pg_webhook_secrets.rs"]
mod pg_webhook_secrets;

#[path = "suite/last_seen.rs"]
mod last_seen;

#[path = "suite/pg_last_seen.rs"]
mod pg_last_seen;

#[path = "suite/pg_group_edit.rs"]
mod pg_group_edit;

#[path = "suite/record_kinds.rs"]
#[expect(dead_code, reason = "the tests of the API need more of each example")]
mod record_kinds;

#[path = "suite/pg_record_edit.rs"]
mod pg_record_edit;

#[path = "suite/pg_removal.rs"]
mod pg_removal;

#[path = "suite/pg_old_targets.rs"]
mod pg_old_targets;

#[path = "suite/pg_import_v2.rs"]
mod pg_import_v2;

#[path = "suite/people.rs"]
#[allow(dead_code, reason = "the API suite uses more of it")]
mod people;

#[path = "suite/fake_provider.rs"]
#[allow(dead_code, reason = "the API suite uses more of it")]
mod fake_provider;

#[path = "suite/pg_sign_in.rs"]
mod pg_sign_in;

#[path = "suite/account_changes_restart.rs"]
mod account_changes_restart;

#[path = "suite/pg_notifications.rs"]
mod pg_notifications;

#[path = "suite/pg_incidents.rs"]
mod pg_incidents;
#[path = "suite/pg_rollouts.rs"]
mod pg_rollouts;

#[path = "suite/pg_recordings.rs"]
mod pg_recordings;

#[path = "suite/pg_live_activities_and_account.rs"]
mod pg_live_activities_and_account;

#[path = "suite/device_removal.rs"]
mod device_removal;

#[path = "suite/sqlite_e2e.rs"]
mod sqlite_e2e;
