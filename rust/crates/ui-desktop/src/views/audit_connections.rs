//! The audit log about connections to other servers and the guests behind them. These entries
//! hold the name of their target.

use super::audit_words::{Words, say};

pub(super) fn words(event: &str) -> Option<Words> {
    Some(match event {
        "connection.added" => say("added the connection {}", "add the connection {}", ""),
        "connection.changed" => say("changed the connection {}", "change the connection {}", ""),
        "connection.removed" => say("removed the connection {}", "remove the connection {}", ""),
        "guest.start" => say("started {}", "start {}", "a guest"),
        "guest.restart" => say("restarted {}", "restart {}", "a guest"),
        "guest.shutdown" => say("shut down {}", "shut down {}", "a guest"),
        "guest.stop" => say("stopped {}", "stop {}", "a guest"),
        _ => return None,
    })
}
