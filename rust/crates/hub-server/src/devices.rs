//! Sends commands to devices and turns every outcome into a sentence a person can read.
//!
//! A command counts as done only when the device says so.

use std::collections::HashSet;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use labtether_hub_db::{HubStore, MemoryStore, StoreError, StoredAsset};
use labtether_protocol::{CommandRequestData, canonical_enrollment_asset_id};
use serde_json::Value;

use crate::demo::device_data::DemoDeviceData;
use crate::http_util::ApiError;
use crate::ws_broker::{AgentBroker, BrokerError, CommandReply};

pub(crate) mod commands;

const REPLY_OK: &str = "ok";
const REPLY_REJECTED: &str = "rejected";
/// How an agent ends its answer when the settings of the device forbid a program.
const REFUSALS: [&str; 2] = ["blocked by runtime policy", "is not allowlisted"];
/// Longest reason copied from a device into an error message.
const MAX_REASON_CHARS: usize = 300;

/// Ends a saved target that means no device. No device id can hold it.
pub(crate) const UNKNOWN_DEVICE: &str = " (unknown device)";

/// Why a device did not do what it was asked. Each text names the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceError {
    /// The saved target means no device, so nothing was sent.
    Unknown(String),
    /// Nothing was sent.
    NotConnected(String),
    /// The agent refused, so nothing changed.
    Refused(String),
    /// The same for a command that a person wrote, with what the device says about it.
    NotAllowed(String, String),
    /// The device tried and could not.
    Failed(String),
    /// The command was sent, but its result is not known.
    NoAnswer(String),
}

impl DeviceError {
    /// Whether the device was left as it was.
    pub fn nothing_happened(&self) -> bool {
        matches!(
            self,
            Self::Unknown(_) | Self::NotConnected(_) | Self::Refused(_) | Self::NotAllowed(..)
        )
    }
}

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(name) => write!(
                f,
                "The Hub does not know which device {name} is. No command was sent to it."
            ),
            Self::NotConnected(name) => write!(f, "{name} is not connected."),
            Self::Refused(name) => write!(f, "{name} does not allow this command."),
            Self::NotAllowed(name, why) => {
                write!(f, "{name} does not allow this command. {why}")
            }
            Self::Failed(message) => f.write_str(message),
            Self::NoAnswer(name) => write!(f, "No answer from {name}."),
        }
    }
}

impl From<DeviceError> for ApiError {
    fn from(err: DeviceError) -> Self {
        let message = err.to_string();
        match err {
            DeviceError::Unknown(_)
            | DeviceError::NotConnected(_)
            | DeviceError::Refused(_)
            | DeviceError::NotAllowed(..) => Self::conflict(message),
            DeviceError::Failed(_) => Self::bad_gateway(message),
            DeviceError::NoAnswer(_) => Self::gateway_timeout(message),
        }
    }
}

/// The connected agents together with the names people gave their devices.
#[derive(Clone)]
pub struct Devices {
    agents: Arc<AgentBroker>,
    store: Arc<dyn HubStore>,
    demo: Arc<RwLock<Option<Arc<DemoDeviceData>>>>,
}

impl Default for Devices {
    fn default() -> Self {
        Self::new(Arc::default(), Arc::new(MemoryStore::new()))
    }
}

impl Devices {
    pub fn new(agents: Arc<AgentBroker>, store: Arc<dyn HubStore>) -> Self {
        Self {
            agents,
            store,
            demo: Arc::default(),
        }
    }

    pub(crate) fn set_demo_data(&self, data: Arc<DemoDeviceData>) {
        *self.demo.write().unwrap_or_else(PoisonError::into_inner) = Some(data);
    }

    pub fn is_connected(&self, asset_id: &str) -> bool {
        if let Some(demo) = self
            .demo
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            && demo.is_connected(asset_id)
        {
            return true;
        }
        self.agents
            .list_connected_agents()
            .iter()
            .any(|agent| agent.asset_id == asset_id)
    }

    /// The ids of the devices whose agent is connected now.
    pub(crate) fn connected(&self) -> HashSet<String> {
        let agents = self.agents.list_connected_agents().into_iter();
        let mut ids: HashSet<String> = agents.map(|agent| agent.asset_id).collect();
        if let Some(demo) = self
            .demo
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            ids.extend(demo.connected_ids().iter().cloned());
        }
        ids
    }

    pub async fn list(&self) -> Result<Vec<StoredAsset>, StoreError> {
        self.store.list_assets().await
    }

    /// Finds a device by id. Devices choose their own names, so a name is not enough to
    /// send a command to one.
    pub async fn find(&self, asset_id: &str) -> Option<StoredAsset> {
        let canonical = canonical_enrollment_asset_id(asset_id);
        let wanted = asset_id.trim();
        if let Ok(Some(asset)) = self.store.get_asset(&canonical).await {
            return Some(asset);
        }
        if wanted != canonical
            && let Ok(Some(asset)) = self.store.get_asset(wanted).await
        {
            return Some(asset);
        }
        None
    }

    /// Closes the connection of one agent, if it has one.
    pub(crate) fn disconnect(&self, asset_id: &str) {
        self.agents.unregister_session(asset_id);
    }

    /// Closes the connection of every agent.
    pub(crate) fn disconnect_all(&self) {
        for agent in self.agents.list_connected_agents() {
            self.agents.unregister_session(&agent.asset_id);
        }
    }

    /// Runs `command` on a device. `doing` completes "nas01 could not …".
    pub async fn run(
        &self,
        target: &str,
        doing: &str,
        command: &str,
    ) -> Result<CommandReply, DeviceError> {
        self.run_within(target, doing, command, time_limit(command))
            .await
    }

    /// Runs `command` like [`Self::run`], waiting at most `limit` for the answer.
    pub async fn run_within(
        &self,
        target: &str,
        doing: &str,
        command: &str,
        limit: Duration,
    ) -> Result<CommandReply, DeviceError> {
        let (name, reply) = self.send(target, command, limit, Duration::ZERO).await?;
        match reply.status.as_str() {
            REPLY_OK => Ok(reply),
            REPLY_REJECTED => Err(DeviceError::Refused(name)),
            _ => {
                let reason = reason(&reply.output);
                Err(if REFUSALS.iter().any(|end| reason.ends_with(end)) {
                    DeviceError::Refused(name)
                } else {
                    DeviceError::Failed(failure(&name, doing, &reason))
                })
            }
        }
    }

    /// Gives a device `limit` for `command`, waits `margin` longer, and returns the name of the
    /// device with its answer.
    async fn send(
        &self,
        target: &str,
        command: &str,
        limit: Duration,
        margin: Duration,
    ) -> Result<(String, CommandReply), DeviceError> {
        if let Some(name) = target.strip_suffix(UNKNOWN_DEVICE) {
            return Err(DeviceError::Unknown(name.to_owned()));
        }
        let (asset_id, name) = match self.find(target).await {
            Some(asset) if asset.name.trim().is_empty() => (asset.asset_id.clone(), asset.asset_id),
            Some(asset) => (asset.asset_id, asset.name),
            None => (target.to_owned(), target.trim().to_owned()),
        };
        let request = CommandRequestData {
            command: command.to_owned(),
            timeout: limit.as_secs().cast_signed(),
            ..CommandRequestData::default()
        };
        let reply = self
            .agents
            .dispatch_command(&asset_id, request, limit + margin)
            .await
            .map_err(|err| match err {
                BrokerError::AgentNotConnected(_) | BrokerError::InvalidAsset => {
                    DeviceError::NotConnected(name.clone())
                }
                _ => DeviceError::NoAnswer(name.clone()),
            })?;
        Ok((name, reply))
    }

    /// Runs a command that answers with JSON.
    pub async fn read(
        &self,
        target: &str,
        doing: &str,
        command: &str,
    ) -> Result<Value, DeviceError> {
        if let Some(demo) = self
            .demo
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            let canonical = canonical_enrollment_asset_id(target);
            if let Some(payload) = demo.read(&canonical, command) {
                return Ok(payload);
            }
        }
        let reply = self.run(target, doing, command).await?;
        serde_json::from_str(&reply.output)
            .map_err(|_| DeviceError::Failed(failure(target, doing, "The answer was not readable")))
    }
}

/// How long a device may take. Each limit is a little longer than the agent's own.
fn time_limit(command: &str) -> Duration {
    let secs = if command.starts_with("sysop.packages.") {
        610
    } else if command.starts_with("sysop.service") {
        35
    } else {
        15
    };
    Duration::from_secs(secs)
}

fn failure(name: &str, doing: &str, reason: &str) -> String {
    if reason.is_empty() {
        format!("{name} could not {doing}.")
    } else {
        format!("{name} could not {doing}: {reason}.")
    }
}

/// Picks the reason out of an agent's reply, without its final full stop.
fn reason(output: &str) -> String {
    let parsed = serde_json::from_str::<Value>(output).ok();
    let error = parsed
        .as_ref()
        .and_then(|value| value.get("error"))
        .and_then(Value::as_str);
    let text = match (error, &parsed) {
        (Some(error), _) => error,
        (None, Some(_)) => "",
        (None, None) => output,
    };
    last_line(text, MAX_REASON_CHARS)
}

/// The last line with text in it, without its final full stop.
fn last_line(text: &str, max_chars: usize) -> String {
    let last_line = text.lines().map(str::trim).rfind(|line| !line.is_empty());
    last_line
        .unwrap_or_default()
        .trim_end_matches('.')
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests {
    use labtether_hub_db::StoredAsset;
    use tokio::sync::mpsc;

    use super::*;
    use crate::ws_broker::BrokerFrame;

    async fn device_answering(status: &'static str, output: &'static str) -> Devices {
        let agents = Arc::new(AgentBroker::default());
        let store = Arc::new(MemoryStore::new());
        let asset = StoredAsset {
            asset_id: "node-01".to_owned(),
            name: "nas01".to_owned(),
            status: "online".to_owned(),
            platform: "linux".to_owned(),
            capabilities: Vec::new(),
            last_seen_unix: 1,
            ..StoredAsset::default()
        };
        store.upsert_asset(asset).await.unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        agents
            .register_session("node-01", "linux", Vec::new(), tx)
            .unwrap();
        let broker = Arc::clone(&agents);
        tokio::spawn(async move {
            while let Some(BrokerFrame::Command { request_id, .. }) = rx.recv().await {
                let reply = CommandReply {
                    status: status.to_owned(),
                    output: output.to_owned(),
                    exit_code: None,
                };
                broker.resolve_reply(&request_id, reply);
            }
        });
        Devices::new(agents, store)
    }

    /// Risk: a refused or failed command is reported as done, or its error names nobody.
    #[tokio::test]
    async fn only_ok_counts_as_done() {
        let command = "sysop.service.restart:nginx";
        let ok = device_answering("ok", "{}").await;
        assert!(ok.run("node-01", "restart nginx", command).await.is_ok());
        let by_name = ok.run("nas01", "restart nginx", command).await;
        assert!(by_name.is_err(), "any device can call itself nas01");

        let refused = device_answering("rejected", "command is not allowed").await;
        let err = refused.run("node-01", "restart nginx", command).await;
        let err = err.unwrap_err();
        assert_eq!(err.to_string(), "nas01 does not allow this command.");
        assert!(err.nothing_happened());

        let output = r#"{"error":"command \"apt-get\" blocked by runtime policy"}"#;
        let blocked = device_answering("error", output).await;
        let command = "sysop.packages.update:curl";
        let err = blocked.run("node-01", "update curl", command).await;
        assert_eq!(err.unwrap_err(), DeviceError::Refused("nas01".to_owned()));

        let output = r#"{"status":"failed","error":"Unit nginx.service not found."}"#;
        let failed = device_answering("error", output).await;
        let err = failed.run("node-01", "restart nginx", command).await;
        let err = err.unwrap_err();
        assert_eq!(
            err.to_string(),
            "nas01 could not restart nginx: Unit nginx.service not found."
        );
        assert!(!err.nothing_happened());

        let gone = Devices::default();
        let err = gone.run("nas01", "restart nginx", command).await;
        assert_eq!(err.unwrap_err().to_string(), "nas01 is not connected.");
    }
}
