//! Tailscale heartbeat metadata on Linux, ported from Go's
//! `internal/agentplatform/tailscale/tailscale.go`.
//!
//! Runs `tailscale status --json` (4 s) and `tailscale version --json`
//! (falling back to `tailscale version`, 3 s each) once at start through
//! the command rules (`CommandPolicy`), adding the parsed `tailscale_*`
//! keys to the heartbeat's static metadata. When `tailscale` is absent
//! from `PATH` or refused by the policy, no extra keys are added
//! (`host_metadata` still reports `tailscale_installed`).

use std::collections::BTreeMap;
use std::time::Duration;

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_platform::look_path;
use labtether_agent_platform::tool_output::tailscale::{parse_status_metadata, parse_version};
use labtether_agent_security::{CommandPolicy, RunRequest, go_outcome};

use crate::commands::Commands;

const STATUS_TIMEOUT: Duration = Duration::from_secs(4);
const VERSION_TIMEOUT: Duration = Duration::from_secs(3);

pub fn register(features: &mut Features, _settings: &Settings, commands: &Commands) {
    for (key, value) in collect(&commands.policy) {
        features.advertise(&key, &value);
    }
}

fn run_tailscale(policy: &CommandPolicy, args: &[&str], timeout: Duration) -> Option<Vec<u8>> {
    let mut request = RunRequest::new("tailscale", args.iter().copied());
    request.timeout = Some(timeout);
    let outcome = go_outcome(policy.run(&request), request.output_limit);
    (outcome.error.is_none() && !outcome.output.is_empty()).then_some(outcome.output)
}

/// Collects Tailscale status and version metadata through `policy`.
pub(crate) fn collect(policy: &CommandPolicy) -> BTreeMap<String, String> {
    if look_path("tailscale", policy.search_path()).is_err() {
        return BTreeMap::new();
    }
    let mut metadata = BTreeMap::new();
    if let Some(status_out) = run_tailscale(policy, &["status", "--json"], STATUS_TIMEOUT) {
        metadata.extend(parse_status_metadata(&status_out));
    }
    let version = run_tailscale(policy, &["version", "--json"], VERSION_TIMEOUT)
        .and_then(|out| parse_version(&out))
        .or_else(|| {
            run_tailscale(policy, &["version"], VERSION_TIMEOUT).and_then(|out| parse_version(&out))
        });
    if let Some(version) = version {
        metadata.insert("tailscale_version".to_owned(), version);
    }
    metadata
}
