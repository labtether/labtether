//! What the running agent says about itself to the people at this device, in the file that
//! `labtether-agent-rs status` and the agent app read
//! ([`labtether_agent_platform::own_status`]). It holds no secrets.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use labtether_agent_config::Environment;
use labtether_agent_core::fsutil;
use labtether_agent_core::v3_loop::V3LinkEvent;
use labtether_agent_platform::own_status::{Link, OwnStatus, Screen};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;

use crate::v3_url::V3_AGENT_WS_PATH;

mod clock;
mod command;
mod counts;
mod place;

pub use command::{is_connected, run};
pub use counts::{Counted, Recount};
pub use place::{to_read, to_write};

const CREDENTIAL_FILE_NAME: &str = "device-credential.json";
/// How often the file is written where the system cannot hold a lock.
const REFRESH: Duration = Duration::from_secs(30);

/// Where the credential the Hub gives this device is kept.
pub fn credential_path(env: &Environment) -> PathBuf {
    match env.get("LABTETHER_DEVICE_CREDENTIAL_FILE") {
        Some(path) => PathBuf::from(path),
        None => state_dir(env).join(CREDENTIAL_FILE_NAME),
    }
}

fn state_dir(env: &Environment) -> PathBuf {
    #[cfg(target_os = "windows")]
    return labtether_agent_platform::windows::windows_default_config_dir(env.get("ProgramData"));
    #[cfg(not(target_os = "windows"))]
    {
        let _ = env;
        PathBuf::from("/var/lib/labtether")
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Applies a change of the connection.
fn apply(status: &mut OwnStatus, event: V3LinkEvent, now: i64) {
    (status.refused, status.known_device) = match event {
        V3LinkEvent::Refused { known_device, .. } => (true, known_device),
        _ => (false, false),
    };
    match event {
        V3LinkEvent::Connected => {
            status.link = Link::Connected;
            status.since_unix = Some(now);
            status.error = None;
        }
        V3LinkEvent::Disconnected => {
            status.link = Link::Disconnected;
            status.since_unix = Some(now);
            status.error = Some("The connection to the Hub closed.".to_owned());
        }
        V3LinkEvent::Failed(message) | V3LinkEvent::Refused { message, .. } => {
            if status.link == Link::Connecting {
                status.link = Link::Disconnected;
            }
            status.error = Some(message);
        }
    }
}

/// Keeps the status file while the agent runs.
pub struct StatusFile {
    path: PathBuf,
    status: OwnStatus,
    counted: Option<Counted>,
    warned: bool,
}

impl StatusFile {
    pub fn new(path: PathBuf, device: &str, ws_url: &str, version: &str) -> Self {
        Self {
            path,
            status: OwnStatus {
                device: device.to_owned(),
                hub: hub_address(ws_url),
                version: version.to_owned(),
                ..OwnStatus::default()
            },
            counted: None,
            warned: false,
        }
    }

    pub fn updates_itself(mut self, updates_itself: bool) -> Self {
        self.status.updates_itself = updates_itself;
        self
    }

    pub fn with_counts(mut self, counted: Counted) -> Self {
        self.counted = Some(counted);
        self
    }

    /// Asks for a new count of packages, when something counts them.
    pub fn recount(&self) -> Option<Recount> {
        self.counted.as_ref().map(Counted::recount)
    }

    /// Writes each change until the agent loop ends. It holds a lock while it runs, so that a
    /// quiet agent needs no writes to show that it lives.
    pub async fn follow(
        mut self,
        mut events: UnboundedReceiver<V3LinkEvent>,
        mut screen: watch::Receiver<Screen>,
    ) {
        let lock = place::lock(&self.path).await;
        // Without a thread that counts, the sender is gone and nothing changes.
        let mut counts = match &self.counted {
            Some(counted) => counted.follow(),
            None => watch::channel(counts::Counts::default()).1,
        };
        self.status.screen = *screen.borrow_and_update();
        self.write();
        loop {
            let before = self.status.clone();
            tokio::select! {
                event = events.recv() => match event {
                    Some(event) => apply(&mut self.status, event, now_unix()),
                    None => break,
                },
                Ok(()) = screen.changed() => {
                    self.status.screen = *screen.borrow_and_update();
                }
                Ok(()) = counts.changed() => {
                    let counts = counts.borrow_and_update().clone();
                    self.status.packages = counts.packages;
                    self.status.containers_running = counts.containers_running;
                }
                () = tokio::time::sleep(REFRESH), if lock.is_none() => {}
            }
            if lock.is_none() || self.status != before {
                self.write();
            }
        }
        self.status.link = Link::Stopped;
        self.write();
        drop(lock);
    }

    fn write(&mut self) {
        self.status.updated_unix = now_unix();
        let Ok(bytes) = serde_json::to_vec(&self.status) else {
            return;
        };
        if let Err(err) = fsutil::write_atomic(&self.path, &bytes, fsutil::PUBLIC)
            && !self.warned
        {
            self.warned = true;
            log::warn!("cannot write {}: {err}", self.path.display());
        }
    }
}

/// `https://hub.example.test:8443` from the WebSocket address, as a browser opens it.
fn hub_address(ws_url: &str) -> String {
    let (scheme, rest) = ws_url.split_once("://").unwrap_or(("wss", ws_url));
    let scheme = if scheme == "ws" { "http" } else { "https" };
    let rest = rest.split('?').next().unwrap_or_default();
    let host = rest.split('/').next().unwrap_or_default();
    // A Hub behind a proxy can have its own path.
    let address = rest.strip_suffix(V3_AGENT_WS_PATH).unwrap_or(host);
    format!("{scheme}://{address}")
}

#[cfg(test)]
#[path = "v3_status_tests.rs"]
mod tests;
