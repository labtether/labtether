//! The Packages page: `package.list` and `package.action`, ported from Go's
//! `HandlePackageList` and `HandlePackageAction`
//! (`internal/agentcore/backends/package_handler.go`).
//!
//! `package.list` returns the installed list (`installed` or empty) or the
//! upgradable list (`upgradable`, echoed in the reply). `package.action`
//! validates package names (`policy.rs`), maps `update` to `upgrade`, runs
//! the detected manager (`apt-get`, `dnf`, `yum`, `zypper`, `pacman`, `apk`)
//! through the command rules with a shared 10-minute deadline and 64 KiB
//! output cap, and checks reboot-required markers.
//!
//! Advertised as Go's Linux agent does: with a package manager on `PATH`,
//! `cap_packages=list,action` and `package_backend=<manager>`; with only a
//! query tool (`dpkg-query` or `rpm`), `cap_packages=list` and
//! `package_backend=<tool>`; with neither, `package_backend=none`.

mod actions;
mod lists;
mod policy;
#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, target_os = "linux"))]
mod tests_actions;
#[cfg(test)]
mod tests_cross_os;
mod updates;

use std::sync::Arc;
use std::time::Duration;

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_platform::process::{current_euid, current_user_account};
use labtether_agent_security::{CommandPolicy, RunRequest};
use labtether_protocol::{
    MSG_PACKAGE_ACTION, MSG_PACKAGE_LIST, MSG_PACKAGE_LISTED, Message, PackageInfo,
    PackageInventory, PackageListedData,
};
use serde_json::Value;

use crate::Commands;

use labtether_agent_platform::tool_output::packages::Package;
use labtether_agent_platform::tool_output::upgradable::Upgrade;
use lists::{detect_backend, detect_manager, list_installed, list_upgradable};
pub(crate) use updates::count_updates;

/// Go's `MaxPackageInventoryPayloadBytes`: a larger reply is replaced by
/// an error.
pub(crate) const MAX_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;
const MAX_REQUEST_ID_BYTES: usize = 512;

/// The command for a package manager. The agent of a Mac is root and starts without `HOME`, and
/// Homebrew wants neither: `as-brew-user` lets it go on as the person that Homebrew belongs to.
pub(crate) fn request(
    program: &str,
    args: impl IntoIterator<Item = impl Into<String>>,
    as_root: bool,
) -> RunRequest {
    let brew = program == "brew";
    let hand_over = (brew && as_root).then(|| "as-brew-user".to_owned());
    let mut request = RunRequest::new(
        program,
        hand_over
            .into_iter()
            .chain(args.into_iter().map(Into::into)),
    );
    if let (true, (_, Some(home))) = (brew, current_user_account()) {
        let home = home.to_string_lossy().into_owned();
        request.env_overrides.push(("HOME".to_owned(), home));
    }
    request
}

fn is_root() -> bool {
    current_euid() == 0
}

pub fn register(features: &mut Features, _settings: &Settings, commands: &Commands) {
    let policy = Arc::clone(&commands.policy);
    let Some(backend) = detect_backend(policy.search_path()) else {
        features.advertise("package_backend", "none");
        return;
    };
    let list_policy = Arc::clone(&policy);
    features.on_message(MSG_PACKAGE_LIST, move |message| {
        Some(handle(message, &list_policy, lists::UPGRADABLE_TIMEOUT))
    });
    if detect_manager(policy.search_path()).is_some() {
        features.on_message(MSG_PACKAGE_ACTION, move |message| {
            Some(actions::handle(message, &policy, actions::ACTION_TIMEOUT))
        });
    }
    features.advertise("package_backend", backend);
}

/// Go's `packageListRequestWire`. A JSON `null` payload is an empty
/// request, as Go reads it; a field that is neither a string nor `null`
/// fails, as in Go.
fn decode(message: &Message) -> Result<(String, String), String> {
    let raw = message.data.as_deref().ok_or("no payload")?;
    let value: Value = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
    let field = |map: &serde_json::Map<String, Value>, key: &str| match map.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(other) => Err(format!("{key} is {other}, not a string")),
    };
    match value {
        Value::Null => Ok((String::new(), String::new())),
        Value::Object(map) => Ok((field(&map, "request_id")?, field(&map, "inventory")?)),
        other => Err(format!("payload is {other}, not an object")),
    }
}

fn reply(
    id: &str,
    inventory: &str,
    packages: Vec<PackageInfo>,
    error: String,
) -> PackageListedData {
    PackageListedData {
        request_id: id.trim().to_owned(),
        inventory: PackageInventory::from(inventory),
        packages,
        error,
    }
}

/// The length of the JSON Go's `json.Marshal` writes for `data`: serde
/// writes `<`, `>`, `&`, U+2028 and U+2029 as they are, Go escapes them.
pub(crate) fn go_json_len(data: &PackageListedData) -> usize {
    let text = serde_json::to_string(data).unwrap_or_default();
    let extra: usize = text
        .chars()
        .map(|c| match c {
            '<' | '>' | '&' => 5,
            '\u{2028}' | '\u{2029}' => 3,
            _ => 0,
        })
        .sum();
    text.len() + extra
}

/// Go's size rule: a reply over [`MAX_PAYLOAD_BYTES`] goes out with no
/// packages and an error instead (the inventory echo kept).
fn bounded(mut data: PackageListedData) -> PackageListedData {
    if go_json_len(&data) > MAX_PAYLOAD_BYTES {
        data.packages = Vec::new();
        data.error = format!("package inventory response exceeds {MAX_PAYLOAD_BYTES} bytes");
    }
    data
}

fn send(data: PackageListedData) -> Message {
    let data = bounded(data);
    let id = data.request_id.clone();
    Message::with_data(MSG_PACKAGE_LISTED, &id, &data).unwrap_or_else(|error| {
        log::warn!("package: failed to marshal package.listed response: {error}");
        Message::bare(MSG_PACKAGE_LISTED, &id)
    })
}

fn error_reply(id: &str, error: &str) -> Message {
    send(reply(id, "", Vec::new(), error.to_owned()))
}

/// The reply to one `package.list` message.
pub(crate) fn handle(message: &Message, policy: &CommandPolicy, timeout: Duration) -> Message {
    let envelope = message.id.trim();
    let (request_id, inventory) = match decode(message) {
        Ok(decoded) => decoded,
        Err(error) => {
            log::warn!("package: invalid package.list request: {error}");
            return error_reply(envelope, "invalid package inventory request");
        }
    };
    let mut request_id = request_id.trim();
    if request_id.is_empty() {
        request_id = envelope;
    }
    if request_id.is_empty() || request_id.len() > MAX_REQUEST_ID_BYTES {
        return error_reply(envelope, "invalid package inventory request id");
    }
    if !envelope.is_empty() && envelope != request_id {
        return error_reply(envelope, "package inventory request id mismatch");
    }
    let inventory = inventory.trim().to_lowercase();
    match inventory.as_str() {
        "" | "installed" => answer_installed(request_id, list_installed(policy)),
        "upgradable" => answer_upgradable(request_id, list_upgradable(policy, timeout)),
        _ => send(reply(
            request_id,
            &inventory,
            Vec::new(),
            "invalid package inventory".into(),
        )),
    }
}

/// The installed-list reply: no inventory echo, as Go's.
pub(crate) fn answer_installed(request_id: &str, list: Result<Vec<Package>, String>) -> Message {
    match list {
        Ok(rows) => {
            let packages = rows
                .into_iter()
                .map(|row| PackageInfo {
                    name: row.name,
                    version: row.version,
                    available_version: String::new(),
                    status: row.status,
                })
                .collect();
            send(reply(request_id, "", packages, String::new()))
        }
        Err(error) => {
            log::warn!("package: failed to collect packages: {error}");
            send(reply(request_id, "", Vec::new(), error))
        }
    }
}

/// The upgradable-list reply, always echoing `upgradable`.
pub(crate) fn answer_upgradable(request_id: &str, list: Result<Vec<Upgrade>, String>) -> Message {
    let (packages, error) = match list {
        Ok(rows) => (
            rows.into_iter()
                .map(|row| PackageInfo {
                    name: row.name,
                    version: row.version,
                    available_version: row.available_version,
                    status: "upgradable".into(),
                })
                .collect(),
            String::new(),
        ),
        Err(error) => {
            log::warn!("package: failed to collect upgradable packages: {error}");
            (Vec::new(), error)
        }
    };
    send(reply(request_id, "upgradable", packages, error))
}
