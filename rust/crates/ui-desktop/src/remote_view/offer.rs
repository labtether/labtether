//! What an agent says about the screen of its device, as words among its capabilities.

use labtether_ui_state::NodeRecord;

const CAPABILITY: &str = "remote_view";
/// The agent shows the screen itself. Without it, a VNC server on the device does.
const DIRECT: &str = "direct";
/// The person at the device has to allow it each time.
const ASKS: &str = "asks";

pub(crate) fn offers_screen(node: &NodeRecord) -> bool {
    node.connected && node.capabilities.iter().any(|name| name == CAPABILITY)
}

/// Only a VNC server may have a password.
pub(crate) fn may_have_password(node: &NodeRecord) -> bool {
    offers_screen(node) && !says(node, DIRECT)
}

pub(crate) fn asks_somebody(node: &NodeRecord) -> bool {
    says(node, ASKS)
}

/// Why a device that may show its screen cannot do it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Obstacle {
    pub reason: &'static str,
    /// What helps, when the reason does not say it.
    pub help: &'static str,
    /// Somebody has to change something on the device.
    pub needs_repair: bool,
}

pub(crate) fn obstacle(node: &NodeRecord) -> Option<Obstacle> {
    if !node.connected || offers_screen(node) {
        return None;
    }
    [
        ("nobody", "Nobody is signed in", "", false),
        (
            "no_helper",
            "The screen helper is not running",
            "It starts when a person signs in on the device.",
            false,
        ),
        (
            "no_permission",
            "macOS does not let LabTether record the screen",
            "System Settings > Privacy & Security > Screen & System Audio Recording allows it.",
            true,
        ),
        (
            "no_tools",
            "GStreamer or its PipeWire plugin is missing",
            "Wayland needs both to show the screen.",
            true,
        ),
        (
            "no_library",
            "The library libxkbcommon-x11 is missing",
            "Install it on the device, then sign out and in there.",
            true,
        ),
    ]
    .into_iter()
    .find(|(word, ..)| says(node, word))
    .map(|(_, reason, help, needs_repair)| Obstacle {
        reason,
        help,
        needs_repair,
    })
}

fn says(node: &NodeRecord, word: &str) -> bool {
    let words = node.capabilities.iter();
    let mut words = words.filter_map(|name| name.strip_prefix(CAPABILITY)?.strip_prefix('.'));
    words.any(|name| name == word)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(capabilities: &[&str]) -> NodeRecord {
        let node = serde_json::json!({
            "asset_id": "nas01", "name": "nas01", "status": "online", "platform": "linux",
            "capabilities": capabilities, "last_seen_unix": null, "connected": true,
        });
        serde_json::from_value(node).expect("node")
    }

    /// Risk: a person waits for a screen that the device cannot show, or is asked for the
    /// password of a VNC server that is not there.
    #[test]
    fn a_device_says_which_screen_it_has_and_why_it_has_none() {
        let own = node(&["remote_view", "remote_view.direct", "remote_view.asks"]);
        assert!(offers_screen(&own) && asks_somebody(&own) && !may_have_password(&own));
        let server = node(&["remote_view"]);
        assert!(offers_screen(&server) && may_have_password(&server));
        let nobody = node(&["remote_view.nobody"]);
        assert!(!offers_screen(&nobody));
        let reason = obstacle(&nobody).map(|obstacle| obstacle.reason);
        assert_eq!(reason, Some("Nobody is signed in"));
        assert_eq!(obstacle(&node(&["power"])), None);
    }
}
