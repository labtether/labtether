//! Lines of the system journal for a v3 Hub.

use labtether_agent_platform::tool_output::journal::JournalEntry;
use labtether_protocol::{MAX_LOG_MESSAGE_BYTES, MAX_LOG_SOURCE_BYTES};

use super::fakebin::{FakeBin, serial};
use crate::Commands;
use crate::logs::hub::{HubLogs, line};

/// Risk: a password in the journal reaches the Hub, whole or as the half that is left when a long
/// line is cut off, or a long line is refused by the Hub.
#[test]
fn lines_for_the_hub_are_clean_and_short() {
    for room in [0, 10, 30, 5000] {
        let message = format!(
            "{} password=hunter2hunter2 \x1b[31m",
            "x".repeat(MAX_LOG_MESSAGE_BYTES.saturating_sub(room))
        );
        let line = line(JournalEntry {
            at_unix: 1_794_798_000,
            timestamp: String::new(),
            level: "warning",
            message,
            source: "s".repeat(500),
        });
        assert!(!line.message.contains("hunter"), "{}", line.message);
        assert!(!line.message.contains('\x1b'));
        assert!(line.message.len() <= MAX_LOG_MESSAGE_BYTES);
        assert!(line.source.len() <= MAX_LOG_SOURCE_BYTES);
    }
}

/// Risk: a person turns the log lines off and the device still sends them.
#[test]
fn the_setting_turns_the_lines_off() {
    let _serial = serial();
    let bin = FakeBin::new();
    bin.program("journalctl", "exit 0");
    let commands = Commands::new(bin.policy(&[]));
    let mut settings = super::settings();
    settings.log_stream_enabled = true;
    assert!(HubLogs::new(&settings, &commands).is_some());
    settings.log_stream_enabled = false;
    assert!(HubLogs::new(&settings, &commands).is_none());
}
