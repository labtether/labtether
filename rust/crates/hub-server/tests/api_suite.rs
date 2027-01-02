//! Consolidated HTTP, PQ TLS, wire contract, and WebSocket broker integration suite.

#[path = "suite/pki.rs"]
mod pki;

#[path = "suite/in_process_hub.rs"]
mod in_process_hub;

#[path = "suite/pq_https_hub.rs"]
mod pq_https_hub;

#[path = "suite/acme_tls.rs"]
mod acme_tls;

#[path = "suite/tailscale_funnel.rs"]
mod tailscale_funnel;

#[path = "suite/live_client_wire_contract.rs"]
mod live_client_wire_contract;

#[path = "suite/accounts_and_keys.rs"]
mod accounts_and_keys;

#[path = "suite/device_enrollment.rs"]
mod device_enrollment;

#[path = "suite/group_targets.rs"]
mod group_targets;

#[path = "suite/group_edit.rs"]
mod group_edit;

#[path = "suite/record_kinds.rs"]
mod record_kinds;

#[path = "suite/record_edit.rs"]
mod record_edit;

#[path = "suite/removal.rs"]
mod removal;

#[path = "suite/device_removal_refusals.rs"]
mod device_removal_refusals;

#[path = "suite/access_removal.rs"]
mod access_removal;

#[path = "suite/terminal.rs"]
mod terminal;

#[path = "suite/mock_bmc.rs"]
mod mock_bmc;

#[path = "suite/ipmi_sol.rs"]
mod ipmi_sol;

#[path = "suite/run_scopes.rs"]
mod run_scopes;

#[path = "suite/remote_view.rs"]
mod remote_view;

#[path = "suite/fake_docker.rs"]
mod fake_docker;

#[path = "suite/docker_hosts.rs"]
mod docker_hosts;

#[path = "suite/docker_registries.rs"]
mod docker_registries;

#[path = "suite/browser_session.rs"]
mod browser_session;
#[path = "suite/fake_servers.rs"]
mod fake_servers;

#[path = "suite/connections.rs"]
mod connections;
#[path = "suite/fake_engine.rs"]
mod fake_engine;
#[path = "suite/unraid_connection.rs"]
mod unraid_connection;

#[path = "suite/docker_containers.rs"]
mod docker_containers;

#[path = "suite/docker_swap_recovery.rs"]
mod docker_swap_recovery;

#[path = "suite/stacks.rs"]
mod stacks;

#[path = "suite/sign_in_limit.rs"]
mod sign_in_limit;

#[path = "suite/webhook_events.rs"]
mod webhook_events;

#[path = "suite/http.rs"]
mod http_calls;

#[path = "suite/parity_and_revocation.rs"]
mod parity_and_revocation;

#[path = "suite/last_seen.rs"]
mod last_seen;

#[path = "suite/connector_last_seen.rs"]
mod connector_last_seen;

#[path = "suite/device_files.rs"]
mod device_files;

#[path = "suite/device_logs.rs"]
mod device_logs;

#[path = "suite/people.rs"]
mod people;

#[path = "suite/passwords.rs"]
mod passwords;

#[path = "suite/roles.rs"]
mod roles;

#[path = "suite/two_factor.rs"]
mod two_factor;

#[path = "suite/fake_provider.rs"]
mod fake_provider;

#[path = "suite/incidents.rs"]
mod incidents;
#[path = "suite/single_sign_on.rs"]
mod single_sign_on;

#[path = "suite/automation_revocation.rs"]
mod automation_revocation;

#[path = "suite/health_check_alerts.rs"]
mod health_check_alerts;

#[path = "suite/demo_mode.rs"]
mod demo_mode;

#[path = "suite/prometheus_metrics.rs"]
mod prometheus_metrics;

#[path = "suite/account_deletion.rs"]
mod account_deletion;
