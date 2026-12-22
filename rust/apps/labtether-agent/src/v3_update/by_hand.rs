//! `labtether-agent-rs update [--allow-older]`: a person on the device updates its agent. Only
//! here an older version can be allowed.

use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use labtether_agent_core::fsutil;
use labtether_agent_update::trial::STAY_CONNECTED;
use labtether_agent_update::{Layout, Mode, Record, Service, Standing, Wanted, abandon};
use labtether_release_trust::TrustedKeys;

use super::{fetch_and_stage, service_settings, trial_limit};

const USAGE: &str = "Usage: labtether-agent-rs update [--allow-older]";
/// Stopping, three starts of the service and the first connection of the earlier agent.
const MORE_TIME: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(500);

pub fn run(args: &[String]) -> ExitCode {
    let allow_older = match args {
        [] => false,
        [flag] if flag == "--allow-older" => true,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match update(allow_older) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

fn update(allow_older: bool) -> Result<String, String> {
    #[cfg(unix)]
    if !rustix::process::geteuid().is_root() {
        return Err("Run this command with sudo.".to_owned());
    }
    let env = &service_settings();
    let layout = Layout::of_running_program()?;
    let standing = Standing::of_this_agent(
        Mode::from_settings(|key| env.get(key)),
        Service::installed(),
        layout.program(),
        TrustedKeys::built_in().as_ref(),
    );
    if let Some(refusal) = standing.refusal(false) {
        return Err(refusal.to_owned());
    }
    let Standing::Ready(_, service) = standing else {
        return Err("This agent cannot be updated.".to_owned());
    };
    let attempt = fsutil::random_hex_16().map_err(|err| err.to_string())?;
    let wanted = Wanted {
        version: None,
        attempt: attempt.clone(),
        allow_older,
    };
    let version = fetch_and_stage(env, crate::VERSION, &layout, &wanted)?;
    println!("Agent {version} is ready. Restarting. What the Hub does on this device now ends.");
    if let Err(problem) = service.restart() {
        abandon(&layout);
        return Err(format!("{problem} The agent was not updated."));
    }
    wait_for_end(&layout, &attempt, trial_limit(env))
}

fn wait_for_end(layout: &Layout, attempt: &str, limit: Duration) -> Result<String, String> {
    let deadline = Instant::now() + limit + STAY_CONNECTED + MORE_TIME;
    while Instant::now() < deadline {
        let ended = Record::read(layout)
            .filter(|record| record.attempt == attempt)
            .and_then(|record| record.ended);
        match ended {
            Some(outcome) if outcome.ok => {
                return Ok(format!("Updated to {}.", outcome.to));
            }
            Some(outcome) => {
                return Err(format!(
                    "Not updated to {}. {} This device still runs {}.",
                    outcome.to, outcome.message, outcome.from
                ));
            }
            None => thread::sleep(POLL),
        }
    }
    Err("The agent has not ended its update yet. See: labtether-agent-rs status".to_owned())
}
