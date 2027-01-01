//! What a device is, for its picture.

use labtether_client_core::hub_records::NodeRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Server,
    Storage,
    Computer,
    Laptop,
    /// A single-board computer, such as a Raspberry Pi.
    Board,
    Vm,
    Container,
    Router,
    Switch,
}

impl DeviceKind {
    /// From the word of the agent or the connection, else from the platform.
    pub fn of(node: &NodeRecord) -> Self {
        let word = node.device_type.as_deref().unwrap_or_default().trim();
        let is = |words: &[&str]| words.iter().any(|known| word.eq_ignore_ascii_case(known));
        if is(&["nas", "storage", "storage-controller", "backup"]) {
            Self::Storage
        } else if is(&["workstation", "desktop", "computer", "pc", "mini pc"]) {
            Self::Computer
        } else if is(&["laptop", "notebook", "portable"]) {
            Self::Laptop
        } else if is(&["sbc", "raspberry-pi", "embedded pc"]) {
            Self::Board
        } else if is(&["vm", "virtual-machine", "qemu"]) {
            Self::Vm
        } else if is(&["lxc", "container", "jail"]) {
            Self::Container
        } else if is(&["router", "gateway", "firewall"]) {
            Self::Router
        } else if is(&["switch", "access-point"]) {
            Self::Switch
        } else if word.is_empty() && is_personal(&node.platform) {
            Self::Computer
        } else {
            Self::Server
        }
    }

    /// The word for a device that runs on another one. The picture says the rest.
    pub const fn guest_word(self) -> Option<&'static str> {
        match self {
            Self::Vm => Some("VM"),
            Self::Container => Some("Container"),
            _ => None,
        }
    }
}

fn is_personal(platform: &str) -> bool {
    ["macos", "darwin", "windows"]
        .iter()
        .any(|known| platform.trim().eq_ignore_ascii_case(known))
}
