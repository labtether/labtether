//! `labtether-agent-rs status`: is this device connected to its Hub? The
//! running agent keeps a small file with the answer; it holds no secrets.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use labtether_agent_config::Environment;
use labtether_agent_core::fsutil;
use labtether_agent_core::v3_loop::V3LinkEvent;
use labtether_agent_platform::gotime::Civil;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedReceiver;

const FILE_NAME: &str = "agent-status.json";
const CREDENTIAL_FILE_NAME: &str = "device-credential.json";
/// `status --wait` when the Hub does not let this device in.
const EXIT_REFUSED: u8 = 3;
/// How often a running agent confirms the file, and when it counts as gone.
const REFRESH: Duration = Duration::from_secs(30);
const STALE_SECONDS: i64 = 90;
const POLL: Duration = Duration::from_millis(500);
const MAX_WAIT_SECONDS: u64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Connecting,
    Connected,
    Disconnected,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Status {
    device: String,
    hub: String,
    state: State,
    /// When it connected, or when the connection was lost.
    since_unix: Option<i64>,
    error: Option<String>,
    /// The Hub does not let this device in; waiting does not help.
    #[serde(default)]
    refused: bool,
    /// The Hub has this device already, with other access.
    #[serde(default)]
    known_device: bool,
    updated_unix: i64,
}

impl Status {
    fn apply(&mut self, event: V3LinkEvent, now: i64) {
        (self.refused, self.known_device) = match event {
            V3LinkEvent::Refused { known_device, .. } => (true, known_device),
            _ => (false, false),
        };
        match event {
            V3LinkEvent::Connected => {
                self.state = State::Connected;
                self.since_unix = Some(now);
                self.error = None;
            }
            V3LinkEvent::Disconnected => {
                self.state = State::Disconnected;
                self.since_unix = Some(now);
                self.error = Some("The connection to the Hub closed.".to_owned());
            }
            V3LinkEvent::Failed(message) | V3LinkEvent::Refused { message, .. } => {
                if self.state == State::Connecting {
                    self.state = State::Disconnected;
                }
                self.error = Some(message);
            }
        }
    }

    fn is_running(&self, now: i64) -> bool {
        self.state != State::Stopped && now - self.updated_unix <= STALE_SECONDS
    }

    fn is_connected(&self, now: i64) -> bool {
        self.state == State::Connected && self.is_running(now)
    }

    fn refusal(&self) -> String {
        let error = self.error.as_deref().unwrap_or_default();
        if self.known_device {
            let error = error.trim_end_matches('.');
            return format!("{error}, then run this again.\n");
        }
        format!(
            "{} is not connected to {}. {error}\n",
            self.device, self.hub
        )
    }

    fn describe(&self, now: &LocalClock) -> String {
        let seconds = now.unix;
        let at = |unix: i64| now.format_time(unix);
        let state = match (self.is_running(seconds), self.state, self.since_unix) {
            (false, ..) => format!("The agent stopped at {}", at(self.updated_unix)),
            (_, State::Connected, Some(since)) => format!("Connected since {}", at(since)),
            (_, State::Disconnected, Some(since)) => format!("Offline since {}", at(since)),
            (_, State::Connecting, _) => "Connecting".to_owned(),
            _ => "Not connected".to_owned(),
        };
        let mut text = format!(
            "Device  {}\nHub     {}\nStatus  {state}\n",
            self.device, self.hub
        );
        if let Some(error) = &self.error {
            text.push_str(&format!("Error   {error}\n"));
        }
        text
    }
}

/// Wall-clock formatter for `status` output, using the host's local time zone
/// without bundling a timezone database into the agent binary.
struct LocalClock {
    unix: i64,
    #[cfg(unix)]
    zone: labtether_agent_platform::gotime::Zone,
    #[cfg(not(unix))]
    utc_only: bool,
}

impl LocalClock {
    fn system() -> Self {
        Self {
            unix: now_unix(),
            #[cfg(unix)]
            zone: labtether_agent_platform::gotime::local_zone(std::env::var("TZ").ok().as_deref()),
            #[cfg(not(unix))]
            utc_only: false,
        }
    }

    #[cfg(test)]
    fn utc(unix: i64) -> Self {
        Self {
            unix,
            #[cfg(unix)]
            zone: labtether_agent_platform::gotime::Zone::utc(),
            #[cfg(not(unix))]
            utc_only: true,
        }
    }

    fn wall(&self, unix: i64) -> Option<Civil> {
        #[cfg(unix)]
        {
            Some(self.zone.civil(unix))
        }
        #[cfg(target_os = "windows")]
        {
            if self.utc_only {
                return Some(Civil::from_unix(unix));
            }
            labtether_agent_windows_sys::local_date_time(unix).map(|dt| Civil {
                year: i64::from(dt.year),
                month: i64::from(dt.month),
                day: i64::from(dt.day),
                hour: i64::from(dt.hour),
                minute: i64::from(dt.minute),
                second: 0,
            })
        }
        #[cfg(not(any(unix, target_os = "windows")))]
        {
            let _ = self.utc_only;
            Some(Civil::from_unix(unix))
        }
    }

    /// `14:05`, with the date when it was another day.
    fn format_time(&self, unix: i64) -> String {
        let (Some(at), Some(today)) = (self.wall(unix), self.wall(self.unix)) else {
            return "an unknown time".to_owned();
        };
        if (at.year, at.month, at.day) == (today.year, today.month, today.day) {
            format!("{:02}:{:02}", at.hour, at.minute)
        } else {
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                at.year, at.month, at.day, at.hour, at.minute
            )
        }
    }
}

pub fn path(env: &Environment) -> PathBuf {
    if let Some(path) = env.get("LABTETHER_AGENT_STATUS_FILE") {
        return PathBuf::from(path);
    }
    state_dir(env).join(FILE_NAME)
}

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

/// Keeps the status file while the agent runs.
pub struct StatusFile {
    path: PathBuf,
    status: Status,
    warned: bool,
}

impl StatusFile {
    pub fn new(path: PathBuf, device: &str, ws_url: &str) -> Self {
        Self {
            path,
            status: Status {
                device: device.to_owned(),
                hub: hub_address(ws_url),
                state: State::Connecting,
                since_unix: None,
                error: None,
                refused: false,
                known_device: false,
                updated_unix: 0,
            },
            warned: false,
        }
    }

    /// Writes each change until the agent loop ends.
    pub async fn follow(mut self, mut events: UnboundedReceiver<V3LinkEvent>) {
        self.write();
        loop {
            match tokio::time::timeout(REFRESH, events.recv()).await {
                Ok(Some(event)) => self.status.apply(event, now_unix()),
                Ok(None) => break,
                Err(_) => {}
            }
            self.write();
        }
        self.status.state = State::Stopped;
        self.write();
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

/// `https://hub.example.test:8443` from the WebSocket address.
fn hub_address(ws_url: &str) -> String {
    let (scheme, rest) = ws_url.split_once("://").unwrap_or(("wss", ws_url));
    let scheme = if scheme == "ws" { "http" } else { "https" };
    let host = rest.split(['/', '?']).next().unwrap_or_default();
    format!("{scheme}://{host}")
}

fn read(path: &Path) -> Result<Option<Status>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| format!("{} is damaged. Restart the agent.", path.display())),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) if err.kind() == ErrorKind::PermissionDenied => {
            Err("You need administrator rights to read the agent's status.".to_owned())
        }
        Err(err) => Err(format!("cannot read {}: {err}", path.display())),
    }
}

/// True when the running agent is connected now; for container health checks.
pub fn is_connected(path: &Path) -> Result<(), String> {
    match read(path)? {
        Some(status) if status.is_connected(now_unix()) => Ok(()),
        Some(status) => Err(status.error.unwrap_or_else(|| "Not connected.".to_owned())),
        None => Err("The agent has not started.".to_owned()),
    }
}

/// Runs `status [--wait <seconds>]`. Success only when connected.
pub fn run(args: &[String], path: &Path) -> ExitCode {
    let wait = match args {
        [] => None,
        [flag, seconds] if flag == "--wait" => match seconds.parse::<u64>() {
            Ok(seconds) if (1..=MAX_WAIT_SECONDS).contains(&seconds) => {
                Some(Duration::from_secs(seconds))
            }
            _ => {
                eprintln!("--wait takes 1 to {MAX_WAIT_SECONDS} seconds.");
                return ExitCode::from(2);
            }
        },
        _ => {
            eprintln!("Usage: labtether-agent-rs status [--wait <seconds>]");
            return ExitCode::from(2);
        }
    };
    let result = match wait {
        None => show(path),
        Some(limit) => wait_connected(path, limit),
    };
    match result {
        Ok((text, code)) => {
            print!("{text}");
            ExitCode::from(code)
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn show(path: &Path) -> Result<(String, u8), String> {
    let status = read(path)?.ok_or(
        "This device has not connected to a v3 Hub. Run: labtether-agent-rs settings wizard",
    )?;
    let now = LocalClock::system();
    let connected = status.is_connected(now.unix);
    Ok((status.describe(&now), u8::from(!connected)))
}

/// Used by the installers: waits for the connection and says how it ended.
fn wait_connected(path: &Path, limit: Duration) -> Result<(String, u8), String> {
    let deadline = Instant::now() + limit;
    loop {
        let status = read(path)?;
        if let Some(status) = &status
            && status.is_connected(now_unix())
        {
            return Ok((
                format!("{} connected to {}\n", status.device, status.hub),
                0,
            ));
        }
        if let Some(status) = &status
            && status.refused
            && status.is_running(now_unix())
        {
            return Ok((status.refusal(), EXIT_REFUSED));
        }
        if Instant::now() >= deadline {
            let status = status.ok_or("The agent did not start.")?;
            let error = status
                .error
                .unwrap_or_else(|| "The agent is still connecting.".to_owned());
            return Ok((
                format!(
                    "{} is not connected to {}. {error}\n",
                    status.device, status.hub
                ),
                1,
            ));
        }
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Status {
        StatusFile::new(
            PathBuf::new(),
            "nas01",
            "wss://hub.example.test:8443/api/v2/agents/ws",
        )
        .status
    }

    fn at(unix: i64) -> LocalClock {
        LocalClock::utc(unix)
    }

    /// Risk: `status` and the installer say "connected" for an agent that
    /// lost its Hub, was killed, or never got through.
    #[test]
    fn only_a_live_connection_counts_as_connected() {
        let start = 1_797_948_300; // 14:05 UTC
        let mut status = status();
        status.updated_unix = start;
        status.apply(
            V3LinkEvent::Failed("No answer from hub.example.test:8443.".to_owned()),
            start,
        );
        assert!(!status.is_connected(start));
        assert_eq!(
            status.describe(&at(start)),
            "Device  nas01\nHub     https://hub.example.test:8443\nStatus  Not connected\n\
             Error   No answer from hub.example.test:8443.\n"
        );

        status.apply(V3LinkEvent::Connected, start);
        assert!(status.is_connected(start + 30));
        assert!(
            status
                .describe(&at(start + 30))
                .ends_with("Status  Connected since 14:05\n")
        );
        // Killed: nothing refreshed the file.
        assert!(!status.is_connected(start + STALE_SECONDS + 1));
        assert!(
            status
                .describe(&at(start + 86_400))
                .contains("The agent stopped at 2026-12-22 14:05")
        );

        let refused = V3LinkEvent::Refused {
            message: "nas01 is already connected to this hub. Revoke it there first.".to_owned(),
            known_device: true,
        };
        status.apply(refused, start + 30);
        assert_eq!(
            status.refusal(),
            "nas01 is already connected to this hub. Revoke it there first, then run this again.\n"
        );

        status.apply(V3LinkEvent::Disconnected, start + 60);
        assert!(!status.is_connected(start + 60));
        assert!(
            status
                .describe(&at(start + 60))
                .contains("Offline since 14:06")
        );
    }
}
