//! The Network page: `network.list` (Linux and macOS) and `network.action`
//! (Linux when `netplan` or `nmcli` is present), ported from Go's
//! `internal/agentcore/sysconfig/network_handler.go` and
//! `network_backend_linuxpath_actions.go`.

#[cfg(target_os = "linux")]
mod actions;
#[cfg(target_os = "linux")]
mod backup;
#[cfg(target_os = "linux")]
mod runtime;
#[cfg(all(test, target_os = "linux"))]
mod tests;

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_platform::interfaces::{self, InterfaceRow};
use labtether_protocol::{
    MSG_NETWORK_LIST, MSG_NETWORK_LISTED, NetInterface, NetworkListData, NetworkListedData,
};

#[cfg(target_os = "linux")]
pub use actions::register_actions;

pub fn register(features: &mut Features, _settings: &Settings) {
    features.on_request(
        MSG_NETWORK_LIST,
        MSG_NETWORK_LISTED,
        request_id,
        |request| answer(request, interfaces::interface_rows()),
    );
    features.advertise("network_backend", "ifconfig");
    #[cfg(not(target_os = "linux"))]
    features.advertise("network_action_backend", "none");
}

fn request_id(request: &NetworkListData) -> &str {
    &request.request_id
}

fn net_interface(row: InterfaceRow) -> NetInterface {
    NetInterface {
        name: row.name,
        state: row.state.to_owned(),
        mac: row.mac,
        mtu: row.mtu,
        ips: row.ips,
        rx_bytes: row.rx_bytes,
        tx_bytes: row.tx_bytes,
        rx_packets: row.rx_packets,
        tx_packets: row.tx_packets,
    }
}

/// The reply for `request`: the interfaces, or the error and none.
pub(crate) fn answer(
    request: NetworkListData,
    rows: std::io::Result<Vec<InterfaceRow>>,
) -> NetworkListedData {
    match rows {
        Ok(rows) => NetworkListedData {
            request_id: request.request_id,
            interfaces: rows.into_iter().map(net_interface).collect(),
            error: String::new(),
        },
        Err(error) => {
            log::warn!("network: failed to collect interfaces: {error}");
            NetworkListedData {
                request_id: request.request_id,
                interfaces: Vec::new(),
                error: error.to_string(),
            }
        }
    }
}
