//! The words the Hub reads to decide what it sends this agent. The agent
//! sends `agent_capability_mode=explicit`, so the Hub sends it only the
//! requests it advertises and answers every other one itself with 422
//! `agent_unsupported` (Hub `internal/agentcaps/agentcaps.go`,
//! `messageNeeds`). The word for a request comes from [`request_offer`]
//! when its handler is registered ([`crate::Features::on_message`]): a
//! page that is registered advertises its word, and nothing else can.
//!
//! The Hub's other words (`terminal`, `desktop`, `webrtc`, `cap_docker`,
//! `cap_settings` and `cap_updates`) are added here only when their handlers
//! arrive; until then a handler for one cannot be registered.

use labtether_protocol::{
    MSG_AGENT_SETTINGS_APPLY, MSG_COMMAND_REQUEST, MSG_CRON_LIST, MSG_DISK_LIST, MSG_DOCKER_ACTION,
    MSG_DOCKER_COMPOSE_ACTION, MSG_DOCKER_COMPOSE_ACTION_V2, MSG_DOCKER_ENDPOINT_TEST,
    MSG_DOCKER_EXEC_CLOSE, MSG_DOCKER_EXEC_INPUT, MSG_DOCKER_EXEC_RESIZE, MSG_DOCKER_EXEC_START,
    MSG_DOCKER_LOGS_START, MSG_DOCKER_LOGS_STOP, MSG_FILE_COPY, MSG_FILE_DELETE, MSG_FILE_LIST,
    MSG_FILE_MKDIR, MSG_FILE_READ, MSG_FILE_RENAME, MSG_FILE_SEARCH, MSG_FILE_WRITE,
    MSG_JOURNAL_QUERY, MSG_NETWORK_ACTION, MSG_NETWORK_LIST, MSG_PACKAGE_ACTION, MSG_PACKAGE_LIST,
    MSG_POWER_ACTION, MSG_PROCESS_KILL, MSG_PROCESS_LIST, MSG_SERVICE_ACTION, MSG_SERVICE_LIST,
    MSG_SSH_KEY_INSTALL, MSG_SSH_KEY_REMOVE, MSG_TERMINAL_CLOSE, MSG_TERMINAL_DATA,
    MSG_TERMINAL_PROBE, MSG_TERMINAL_RESIZE, MSG_TERMINAL_START, MSG_TERMINAL_TMUX_KILL,
    MSG_USERS_LIST, MSG_WEBSERVICE_SYNC, MSG_WOL_SEND,
};

/// The key that tells the Hub the advertisement is complete, and its only
/// value the Hub acts on.
pub const MODE_KEY: &str = "agent_capability_mode";
pub const MODE_EXPLICIT: &str = "explicit";

/// The key naming a limited build, and the one value the Hub reports. The
/// console shows it as "Monitoring only"; it does not change what the Hub
/// sends.
pub const EDITION_KEY: &str = "agent_edition";
pub const EDITION_MONITORING: &str = "monitoring";

/// How the Hub expects a request type to be advertised in the heartbeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// A token inside a comma-joined `cap_*` metadata key.
    Metadata(&'static str, &'static str),
    /// A token inside the heartbeat's `capabilities` list.
    Capability(&'static str),
}

/// `(request, offer)`: what the Hub needs in the heartbeat before it sends
/// `request`, copied from Hub `internal/agentcaps/agentcaps.go`.
const REQUEST_OFFERS: &[(&str, Offer)] = &[
    (MSG_DISK_LIST, Offer::Metadata("cap_disks", "list")),
    (MSG_PROCESS_LIST, Offer::Metadata("cap_processes", "list")),
    (MSG_PROCESS_KILL, Offer::Metadata("cap_processes", "kill")),
    (MSG_SERVICE_LIST, Offer::Metadata("cap_services", "list")),
    (
        MSG_SERVICE_ACTION,
        Offer::Metadata("cap_services", "action"),
    ),
    (MSG_NETWORK_LIST, Offer::Metadata("cap_network", "list")),
    (MSG_NETWORK_ACTION, Offer::Metadata("cap_network", "action")),
    (MSG_PACKAGE_LIST, Offer::Metadata("cap_packages", "list")),
    (
        MSG_PACKAGE_ACTION,
        Offer::Metadata("cap_packages", "action"),
    ),
    (MSG_CRON_LIST, Offer::Metadata("cap_schedules", "list")),
    (MSG_USERS_LIST, Offer::Metadata("cap_users", "list")),
    (MSG_JOURNAL_QUERY, Offer::Metadata("cap_logs", "query")),
    (
        MSG_WEBSERVICE_SYNC,
        Offer::Metadata("cap_web_services", "sync"),
    ),
    (MSG_WOL_SEND, Offer::Metadata("cap_wol", "send")),
    (
        MSG_SSH_KEY_INSTALL,
        Offer::Metadata("cap_ssh_keys", "manage"),
    ),
    (
        MSG_SSH_KEY_REMOVE,
        Offer::Metadata("cap_ssh_keys", "manage"),
    ),
    (MSG_COMMAND_REQUEST, Offer::Metadata("cap_commands", "run")),
    (MSG_POWER_ACTION, Offer::Capability("power")),
    (MSG_FILE_LIST, Offer::Capability("files")),
    (MSG_FILE_READ, Offer::Capability("files")),
    (MSG_FILE_WRITE, Offer::Capability("files")),
    (MSG_FILE_MKDIR, Offer::Capability("files")),
    (MSG_FILE_DELETE, Offer::Capability("files")),
    (MSG_FILE_RENAME, Offer::Capability("files")),
    (MSG_FILE_COPY, Offer::Capability("files")),
    (MSG_FILE_SEARCH, Offer::Capability("files")),
    (MSG_DOCKER_ACTION, Offer::Metadata("cap_docker", "manage")),
    (
        MSG_DOCKER_COMPOSE_ACTION,
        Offer::Metadata("cap_docker", "manage"),
    ),
    (
        MSG_DOCKER_COMPOSE_ACTION_V2,
        Offer::Metadata("cap_docker", "manage"),
    ),
    (
        MSG_DOCKER_ENDPOINT_TEST,
        Offer::Metadata("cap_docker", "manage"),
    ),
    (
        MSG_DOCKER_LOGS_START,
        Offer::Metadata("cap_docker", "manage"),
    ),
    (
        MSG_DOCKER_LOGS_STOP,
        Offer::Metadata("cap_docker", "manage"),
    ),
    (
        MSG_DOCKER_EXEC_START,
        Offer::Metadata("cap_docker", "manage"),
    ),
    (
        MSG_DOCKER_EXEC_INPUT,
        Offer::Metadata("cap_docker", "manage"),
    ),
    (
        MSG_DOCKER_EXEC_RESIZE,
        Offer::Metadata("cap_docker", "manage"),
    ),
    (
        MSG_DOCKER_EXEC_CLOSE,
        Offer::Metadata("cap_docker", "manage"),
    ),
    (
        MSG_AGENT_SETTINGS_APPLY,
        Offer::Metadata("cap_settings", "apply"),
    ),
    (MSG_TERMINAL_PROBE, Offer::Capability("terminal")),
    (MSG_TERMINAL_START, Offer::Capability("terminal")),
    (MSG_TERMINAL_DATA, Offer::Capability("terminal")),
    (MSG_TERMINAL_RESIZE, Offer::Capability("terminal")),
    (MSG_TERMINAL_CLOSE, Offer::Capability("terminal")),
    (MSG_TERMINAL_TMUX_KILL, Offer::Capability("terminal")),
];

/// Tokens that make the Hub send nothing, so no handler stands behind
/// them: `stored` (the Hub reads the logs it keeps) and `stream` (the Hub
/// takes the `log.batch` messages the agent sends on its own).
const NO_REQUEST_TOKENS: &[(&str, &str)] = &[("cap_logs", "stored"), ("cap_logs", "stream")];

/// What the Hub needs in the heartbeat before it sends `request`, if the
/// Hub's rule has a row for it.
pub fn request_offer(request: &str) -> Option<Offer> {
    REQUEST_OFFERS
        .iter()
        .find(|(kind, _)| *kind == request)
        .map(|(_, offer)| *offer)
}

/// Whether `token` in `key` is one the Hub sends no request for.
pub fn is_no_request_token(key: &str, token: &str) -> bool {
    NO_REQUEST_TOKENS.contains(&(key, token))
}

/// Keys only the advertisement itself may set: a `cap_*` key holds the
/// words of registered handlers, and the mode and edition say what the
/// words mean.
pub(crate) fn is_reserved_key(key: &str) -> bool {
    key.starts_with("cap_") || key == MODE_KEY || key == EDITION_KEY
}
