//! `labtether-agent-rs configure KEY=VALUE` and `labtether-agent-rs restart`: what the agent app
//! asks the system to do with administrator rights. Only the settings below can be changed this
//! way. Each ends when the agent runs again, and says in one sentence what went wrong.

use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use labtether_agent_config::Environment;
use labtether_agent_config::files::{MAX_SECRET_FILE_BYTES, read_bounded};
use labtether_agent_core::fsutil;
use labtether_agent_platform::own_status::{self, Link, Liveness, lock_path};
use labtether_agent_update::{Layout, Record, Service};

use crate::{v3_setup, v3_status};

const SETTINGS: [(&str, &[&str]); 2] = [
    ("LABTETHER_REMOTE_VIEW", &["off", "ask", "on"]),
    ("LABTETHER_UPDATES", &["on", "manual"]),
];
/// On Windows `PRIVATE` adds the account that runs this, whose programs could then change the file
/// without administrator rights. There the file gets the rights of its folder, as from
/// install-agent.ps1: only administrators and the system.
const MODE: u32 = if cfg!(windows) {
    fsutil::PUBLIC
} else {
    fsutil::PRIVATE
};
const START_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(250);

pub fn configure(args: &[String], env: &Environment) -> ExitCode {
    end(change(args, env))
}

pub fn restart(args: &[String], env: &Environment) -> ExitCode {
    end(match args {
        [] => service_to_restart(env).and_then(|service| start_again(service, env)),
        _ => Err("Usage: labtether-agent-rs restart".to_owned()),
    })
}

fn end(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

fn change(args: &[String], env: &Environment) -> Result<(), String> {
    let (key, value) = wanted(args)?;
    let service = service_to_restart(env)?;
    let path = v3_setup::settings_file(env);
    let old = read_bounded(&path, MAX_SECRET_FILE_BYTES)
        .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
    let old = String::from_utf8(old)
        .map_err(|_| format!("{} is not a text file in UTF-8.", path.display()))?;
    let new = with_line(&old, key, value);
    if new != old {
        fsutil::write_atomic(&path, new.as_bytes(), MODE)
            .map_err(|error| format!("Cannot write {}: {error}", path.display()))?;
    }
    start_again(service, env)
}

fn wanted(args: &[String]) -> Result<(&'static str, &'static str), String> {
    let [pair] = args else {
        return Err("Usage: labtether-agent-rs configure KEY=VALUE".to_owned());
    };
    let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
    let Some((key, values)) = SETTINGS.iter().find(|(name, _)| *name == key) else {
        let names = SETTINGS.map(|(name, _)| name).join(" and ");
        return Err(format!("This command only changes {names}."));
    };
    let value = values.iter().find(|one| **one == value);
    let value = value.ok_or_else(|| format!("{key} can be {}.", values.join(", ")))?;
    Ok((key, value))
}

/// The settings with this line in them. Everything else stays as somebody wrote it.
fn with_line(old: &str, key: &str, value: &str) -> String {
    let line_end = if old.contains("\r\n") { "\r\n" } else { "\n" };
    let sets_it = |line: &str| {
        let name = line.trim_start_matches('\u{feff}').split_once('=');
        name.is_some_and(|(name, _)| name.trim() == key)
    };
    let mut is_set = false;
    let mut new = String::with_capacity(old.len() + key.len() + value.len() + 3);
    for line in old.split_inclusive('\n') {
        if !sets_it(line) {
            new.push_str(line);
        } else if !is_set {
            is_set = true;
            new.push_str(&format!("{key}={value}{line_end}"));
        }
    }
    if !is_set {
        if !new.is_empty() && !new.ends_with('\n') {
            new.push_str(line_end);
        }
        new.push_str(&format!("{key}={value}{line_end}"));
    }
    new
}

fn service_to_restart(env: &Environment) -> Result<Service, String> {
    check_rights(&v3_setup::settings_file(env))?;
    let service = Service::installed()
        .ok_or("The agent is not installed as a service on this device.".to_owned())?;
    // The agent that is on trial would count this as a start that failed.
    let is_updating = Layout::of_running_program()
        .ok()
        .and_then(|layout| Record::read(&layout))
        .is_some_and(|record| record.is_open());
    if is_updating {
        return Err("The agent is being updated. Try again in a few minutes.".to_owned());
    }
    Ok(service)
}

/// Only an administrator can change the settings file, so this also covers `restart`.
fn check_rights(settings: &Path) -> Result<(), String> {
    #[cfg(unix)]
    if !rustix::process::geteuid().is_root() {
        return Err("Run this command with sudo.".to_owned());
    }
    match std::fs::OpenOptions::new().append(true).open(settings) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            Err("Run this command as an administrator.".to_owned())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Err("The agent is not set up on this device.".to_owned())
        }
        Err(error) => Err(format!("Cannot open {}: {error}", settings.display())),
    }
}

fn start_again(service: Service, env: &Environment) -> Result<(), String> {
    let before = lock_time(env);
    service.restart()?;
    let deadline = Instant::now() + START_LIMIT;
    while Instant::now() < deadline {
        thread::sleep(POLL);
        if lock_time(env) != before && is_running(env) {
            return Ok(());
        }
    }
    Err("The agent did not start again within a minute.".to_owned())
}

/// Each agent makes a new lock when it starts.
fn lock_time(env: &Environment) -> Option<SystemTime> {
    let lock = lock_path(&v3_status::to_read(env));
    std::fs::metadata(lock).ok()?.modified().ok()
}

fn is_running(env: &Environment) -> bool {
    let status = own_status::read(&v3_status::to_read(env)).ok().flatten();
    status.is_some_and(|(status, liveness)| {
        liveness == Liveness::Running && status.link != Link::Stopped
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    /// Risk: an app without rights asks for this with the password of an administrator. Any
    /// other setting, or a second line in the value, would let it send the agent to another Hub.
    #[test]
    fn only_two_settings_with_their_own_values_can_be_changed() {
        let ask = wanted(&words(&["LABTETHER_REMOTE_VIEW=ask"]));
        assert_eq!(ask, Ok(("LABTETHER_REMOTE_VIEW", "ask")));
        for args in [
            &["LABTETHER_HUB_URL=https://192.0.2.10"][..],
            &["LABTETHER_UPDATES=off"],
            &["LABTETHER_UPDATES=on\nLABTETHER_HUB_URL=https://192.0.2.10"],
            &["LABTETHER_UPDATES"],
            &["LABTETHER_UPDATES=on", "LABTETHER_REMOTE_VIEW=on"],
            &[],
        ] {
            assert!(wanted(&words(args)).is_err(), "{args:?}");
        }
    }

    /// Risk: a switch in the app loses what somebody wrote in the settings, or adds a line that
    /// an older one further down wins from.
    #[test]
    fn a_change_keeps_the_rest_of_the_settings() {
        let old = "\u{feff}# mine\nLABTETHER_HUB_URL=https://192.0.2.10\n#LABTETHER_UPDATES=off\n\
                   LABTETHER_UPDATES = off\nAGENT_PORT=\"1\"\nLABTETHER_UPDATES=off";
        assert_eq!(
            with_line(old, "LABTETHER_UPDATES", "on"),
            "\u{feff}# mine\nLABTETHER_HUB_URL=https://192.0.2.10\n#LABTETHER_UPDATES=off\n\
             LABTETHER_UPDATES=on\nAGENT_PORT=\"1\"\n"
        );
        assert_eq!(
            with_line("A=1\r\nB=2", "LABTETHER_REMOTE_VIEW", "ask"),
            "A=1\r\nB=2\r\nLABTETHER_REMOTE_VIEW=ask\r\n"
        );
    }
}
