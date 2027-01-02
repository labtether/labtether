//! `labtether-agent-rs status`: what the file says, in words.

use std::io::ErrorKind;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use labtether_agent_config::Environment;
use labtether_agent_platform::own_status::{self, Link, Liveness, OwnStatus};

use super::clock::LocalClock;
use super::{now_unix, place};

/// `status --wait` when the Hub does not let this device in.
const EXIT_REFUSED: u8 = 3;
const POLL: Duration = Duration::from_millis(500);
const MAX_WAIT_SECONDS: u64 = 600;

pub(super) fn is_live(status: &OwnStatus, now: i64, liveness: Liveness) -> bool {
    status.link == Link::Connected && status.is_running(now, liveness)
}

pub(super) fn refusal(status: &OwnStatus) -> String {
    let error = status.error.as_deref().unwrap_or_default();
    if status.known_device {
        let error = error.trim_end_matches('.');
        return format!("{error}, then run this again.\n");
    }
    let (device, hub) = (&status.device, &status.hub);
    format!("{device} is not connected to {hub}. {error}\n")
}

pub(super) fn describe(status: &OwnStatus, now: &LocalClock, liveness: Liveness) -> String {
    let at = |unix: i64| now.format_time(unix);
    let is_running = status.is_running(now.unix, liveness);
    let state = match (is_running, status.link, status.since_unix) {
        (false, ..) => format!("The agent stopped at {}", at(status.updated_unix)),
        (_, Link::Connected, Some(since)) => format!("Connected since {}", at(since)),
        (_, Link::Disconnected, Some(since)) => format!("Offline since {}", at(since)),
        (_, Link::Connecting, _) => "Connecting".to_owned(),
        _ => "Not connected".to_owned(),
    };
    let (device, hub) = (&status.device, &status.hub);
    let mut text = format!("Device  {device}\nHub     {hub}\nStatus  {state}\n");
    if let Some(error) = &status.error {
        text.push_str(&format!("Error   {error}\n"));
    }
    text
}

fn read(env: &Environment) -> Result<Option<(OwnStatus, Liveness)>, String> {
    let path = place::to_read(env);
    own_status::read(&path).map_err(|err| match err.kind() {
        ErrorKind::PermissionDenied => {
            "You need administrator rights to read the agent's status.".to_owned()
        }
        ErrorKind::InvalidData | ErrorKind::UnexpectedEof => {
            format!("{} is damaged. Restart the agent.", path.display())
        }
        _ => format!("cannot read {}: {err}", path.display()),
    })
}

/// True when the running agent is connected now; for container health checks.
pub fn is_connected(env: &Environment) -> Result<(), String> {
    match read(env)? {
        Some((status, liveness)) if is_live(&status, now_unix(), liveness) => Ok(()),
        Some((status, _)) => Err(status.error.unwrap_or_else(|| "Not connected.".to_owned())),
        None => Err("The agent has not started.".to_owned()),
    }
}

/// Runs `status [--wait <seconds>]`. Success only when connected.
pub fn run(args: &[String], env: &Environment) -> ExitCode {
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
        None => show(env),
        Some(limit) => wait_connected(env, limit),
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

fn show(env: &Environment) -> Result<(String, u8), String> {
    let (status, liveness) = read(env)?.ok_or(
        "This device has not connected to a v3 Hub. Run: labtether-agent-rs settings wizard",
    )?;
    let now = LocalClock::system();
    let code = u8::from(!is_live(&status, now.unix, liveness));
    Ok((describe(&status, &now, liveness), code))
}

/// Used by the installers: waits for the connection and says how it ended.
fn wait_connected(env: &Environment, limit: Duration) -> Result<(String, u8), String> {
    let deadline = Instant::now() + limit;
    loop {
        let entry = read(env)?;
        if let Some((status, liveness)) = &entry {
            if is_live(status, now_unix(), *liveness) {
                let (device, hub) = (&status.device, &status.hub);
                return Ok((format!("{device} connected to {hub}\n"), 0));
            }
            if status.refused && status.is_running(now_unix(), *liveness) {
                return Ok((refusal(status), EXIT_REFUSED));
            }
        }
        if Instant::now() >= deadline {
            let (status, _) = entry.ok_or("The agent did not start.")?;
            let error = status.error.as_deref();
            let error = error.unwrap_or("The agent is still connecting.");
            let (device, hub) = (&status.device, &status.hub);
            return Ok((format!("{device} is not connected to {hub}. {error}\n"), 1));
        }
        std::thread::sleep(POLL);
    }
}
