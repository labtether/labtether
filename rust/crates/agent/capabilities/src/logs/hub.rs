//! New lines of the system journal for a v3 Hub: warnings and worse, without
//! the secrets in them. One thread reads `journalctl --follow` while the
//! agent runs; the connection takes the lines from a [`LogQueue`].

use std::sync::{Arc, Once};

use labtether_agent_config::Settings;
use labtether_agent_core::Stop;
use labtether_agent_core::v3_loop::{LogQueue, V3LogReader};
use labtether_agent_platform::command_exists;
use labtether_agent_platform::tool_output::journal::JournalEntry;
use labtether_agent_security::{CommandPolicy, hide_secrets, sanitize_log_value};
use labtether_protocol::{DeviceLogLine, MAX_LOG_MESSAGE_BYTES, MAX_LOG_SOURCE_BYTES};

use super::stream::{journal, restart_on_failure};
use crate::Commands;

/// Without `--all`, journalctl leaves out a message of 4 KiB or more.
pub(crate) const HUB_ARGS: [&str; 6] = [
    "--follow",
    "--output=json",
    "--lines=0",
    "--priority=warning",
    "--all",
    "--output-fields=MESSAGE,PRIORITY,SYSLOG_IDENTIFIER,_SYSTEMD_UNIT",
];
/// Room for the words that say that a text was cut off.
const CUT_OFF: usize = "...(truncated)".len();

pub(crate) struct HubLogs {
    policy: Arc<CommandPolicy>,
    queue: Arc<LogQueue>,
    stop: Stop,
    started: Once,
}

impl HubLogs {
    pub(crate) fn new(settings: &Settings, commands: &Commands) -> Option<Self> {
        let policy = Arc::clone(&commands.policy);
        let reads =
            settings.log_stream_enabled && command_exists("journalctl", policy.search_path());
        reads.then(|| Self {
            policy,
            queue: Arc::default(),
            stop: Stop::new(),
            started: Once::new(),
        })
    }
}

impl V3LogReader for HubLogs {
    fn follow(&self) -> Arc<LogQueue> {
        self.started.call_once(|| {
            let (policy, queue) = (Arc::clone(&self.policy), Arc::clone(&self.queue));
            let stop = self.stop.clone();
            let read = move || {
                restart_on_failure(&stop, &mut || {
                    journal(&policy, &HUB_ARGS, &stop, &mut |entry| {
                        queue.push(line(entry));
                    })
                });
            };
            let thread = std::thread::Builder::new().name("system-log".to_owned());
            if let Err(err) = thread.spawn(read) {
                log::error!("the system log cannot be read: {err}");
            }
        });
        Arc::clone(&self.queue)
    }
}

impl Drop for HubLogs {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

/// The secrets go before the text is cut, so that no half of one stays.
pub(crate) fn line(entry: JournalEntry) -> DeviceLogLine {
    DeviceLogLine {
        at_unix: entry.at_unix,
        level: entry.level.to_owned(),
        source: sanitize_log_value(&entry.source, MAX_LOG_SOURCE_BYTES - CUT_OFF),
        message: sanitize_log_value(
            &hide_secrets(&entry.message),
            MAX_LOG_MESSAGE_BYTES - CUT_OFF,
        ),
    }
}
