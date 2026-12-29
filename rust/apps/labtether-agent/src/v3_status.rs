//! `labtether-agent-rs status`: is this device connected to its Hub? The
//! running agent keeps a small file with the answer; it holds no secrets.

use std::fs::{File, OpenOptions, TryLockError};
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
/// Fallback refresh interval only when the OS/filesystem cannot hold a lock.
const REFRESH: Duration = Duration::from_secs(30);
const STALE_SECONDS: i64 = 90;
const POLL: Duration = Duration::from_millis(500);
const MAX_WAIT_SECONDS: u64 = 600;
const LOCK_ATTEMPTS: usize = 10;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Connecting,
    Connected,
    Disconnected,
    Stopped,
}

/// Whether the agent's status lock file proves the daemon is live or gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Liveness {
    /// Exclusive lock is held by a live agent process.
    Locked,
    /// Lock file exists and is unlocked: the agent is gone (including SIGKILL).
    Unlocked,
    /// Lock file is absent or unreadable: fall back to `STALE_SECONDS`.
    Unknown,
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
    /// Applies one link event and returns `true` when any persisted field changed.
    fn apply(&mut self, event: V3LinkEvent, now: i64) -> bool {
        let before = (
            self.state,
            self.since_unix,
            self.error.clone(),
            self.refused,
            self.known_device,
        );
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
        before
            != (
                self.state,
                self.since_unix,
                self.error.clone(),
                self.refused,
                self.known_device,
            )
    }

    fn is_running(&self, now: i64, liveness: Liveness) -> bool {
        if self.state == State::Stopped {
            return false;
        }
        match liveness {
            Liveness::Locked => true,
            Liveness::Unlocked => false,
            Liveness::Unknown => now - self.updated_unix <= STALE_SECONDS,
        }
    }

    fn is_connected(&self, now: i64, liveness: Liveness) -> bool {
        self.state == State::Connected && self.is_running(now, liveness)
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

    fn describe(&self, now: &LocalClock, liveness: Liveness) -> String {
        let seconds = now.unix;
        let at = |unix: i64| now.format_time(unix);
        let state = match (
            self.is_running(seconds, liveness),
            self.state,
            self.since_unix,
        ) {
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

fn lock_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

/// Acquires an exclusive OS lock on `<status>.lock` so readers can prove the
/// daemon is alive without periodic disk writes or fsync wear.
async fn acquire_lock(path: &Path) -> Option<File> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let lock = lock_path(path);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock)
        .ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(fsutil::PUBLIC));
    }
    for attempt in 0..LOCK_ATTEMPTS {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(TryLockError::WouldBlock) if attempt + 1 < LOCK_ATTEMPTS => {
                tokio::time::sleep(LOCK_RETRY_DELAY).await;
            }
            Err(_) => return None,
        }
    }
    None
}

/// Checks whether a live agent holds `<status>.lock`.
fn probe_liveness(path: &Path) -> Liveness {
    let Ok(file) = File::open(lock_path(path)) else {
        return Liveness::Unknown;
    };
    match file.try_lock_shared() {
        Err(TryLockError::WouldBlock) => Liveness::Locked,
        Ok(()) => Liveness::Unlocked,
        Err(TryLockError::Error(_)) => Liveness::Unknown,
    }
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

    /// Writes each state change until the agent loop ends. Holds an OS lock
    /// file while running so idle periods need zero disk writes.
    pub async fn follow(mut self, mut events: UnboundedReceiver<V3LinkEvent>) {
        let lock = acquire_lock(&self.path).await;
        self.write();
        if lock.is_some() {
            while let Some(event) = events.recv().await {
                if self.status.apply(event, now_unix()) {
                    self.write();
                }
            }
        } else {
            loop {
                match tokio::time::timeout(REFRESH, events.recv()).await {
                    Ok(Some(event)) => {
                        self.status.apply(event, now_unix());
                    }
                    Ok(None) => break,
                    Err(_) => {}
                }
                self.write();
            }
        }
        self.status.state = State::Stopped;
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

/// `https://hub.example.test:8443` from the WebSocket address.
fn hub_address(ws_url: &str) -> String {
    let (scheme, rest) = ws_url.split_once("://").unwrap_or(("wss", ws_url));
    let scheme = if scheme == "ws" { "http" } else { "https" };
    let host = rest.split(['/', '?']).next().unwrap_or_default();
    format!("{scheme}://{host}")
}

fn read(path: &Path) -> Result<Option<(Status, Liveness)>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(|status| Some((status, probe_liveness(path))))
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
        Some((status, liveness)) if status.is_connected(now_unix(), liveness) => Ok(()),
        Some((status, _)) => Err(status.error.unwrap_or_else(|| "Not connected.".to_owned())),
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
    let (status, liveness) = read(path)?.ok_or(
        "This device has not connected to a v3 Hub. Run: labtether-agent-rs settings wizard",
    )?;
    let now = LocalClock::system();
    let connected = status.is_connected(now.unix, liveness);
    Ok((status.describe(&now, liveness), u8::from(!connected)))
}

/// Used by the installers: waits for the connection and says how it ended.
fn wait_connected(path: &Path, limit: Duration) -> Result<(String, u8), String> {
    let deadline = Instant::now() + limit;
    loop {
        let entry = read(path)?;
        if let Some((status, liveness)) = &entry
            && status.is_connected(now_unix(), *liveness)
        {
            return Ok((
                format!("{} connected to {}\n", status.device, status.hub),
                0,
            ));
        }
        if let Some((status, liveness)) = &entry
            && status.refused
            && status.is_running(now_unix(), *liveness)
        {
            return Ok((status.refusal(), EXIT_REFUSED));
        }
        if Instant::now() >= deadline {
            let (status, _) = entry.ok_or("The agent did not start.")?;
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
#[path = "v3_status_tests.rs"]
mod tests;
