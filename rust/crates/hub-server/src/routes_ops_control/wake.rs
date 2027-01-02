//! Wakes a device that is off.
//!
//! The packet is a broadcast, so it has to start in the network of the sleeping device. A Hub in
//! a container is not in that network. Every connected agent sends the packet too, because the
//! Hub does not know which of them is near.

use std::io;
use std::net::Ipv4Addr;
use std::path::Path;
use std::time::Duration;

use labtether_hub_core::operations::{build_magic_packet, parse_mac_address};
use tokio::net::UdpSocket;
use tokio::task::JoinSet;

use super::{ApiError, OpsControlState};

const WAKE_PORT: u16 = 9;
/// The word of an agent that can send the packet.
const WAKE_CAPABILITY: &str = "wake";
/// More helpers do not reach more networks at home.
const MAX_HELPERS: usize = 32;
const HELPER_LIMIT: Duration = Duration::from_secs(5);
/// Lets a Hub in a container that has its own address in the network send the packet itself.
const HUB_SENDS_VARIABLE: &str = "LABTETHER_WOL_HUB_BROADCAST";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum WakeError {
    /// Nobody told the Hub the address of this device.
    UnknownMac(String),
    /// The Hub is in a container and no other device could send the packet.
    NoHelper,
    NotSent,
}

impl From<WakeError> for ApiError {
    fn from(error: WakeError) -> Self {
        match error {
            WakeError::UnknownMac(name) => Self::conflict(format!(
                "The Hub does not know the MAC address of {name} yet. It learns it while the agent is connected."
            )),
            WakeError::NoHelper => Self::conflict(
                "A Hub in Docker needs another device to send the wake-up packet. Connect one with an agent in the same network.",
            ),
            WakeError::NotSent => Self::bad_gateway("The Hub could not send the wake-up packet."),
        }
    }
}

/// Whether a packet of the Hub itself reaches the network around it.
pub(super) fn hub_can_send() -> bool {
    let asked = std::env::var(HUB_SENDS_VARIABLE).unwrap_or_default();
    asked.trim().eq_ignore_ascii_case("true")
        || !["/.dockerenv", "/run/.containerenv"]
            .iter()
            .any(|mark| Path::new(mark).exists())
}

/// The MAC address that the agent of this device reported last.
pub(super) async fn known_mac(state: &OpsControlState, asset_id: &str) -> Option<String> {
    state.devices.find(asset_id).await?.mac_address
}

/// Sends the packet and returns who sent it.
pub(super) async fn send(
    state: &OpsControlState,
    asset_id: &str,
    mac_address: &str,
) -> Result<String, WakeError> {
    let (by_hub, helpers) = tokio::join!(
        async { state.hub_can_wake && send_from_hub(mac_address).await.is_ok() },
        send_from_helpers(state, asset_id, mac_address),
    );
    let devices = match helpers {
        1 => "1 device".to_owned(),
        _ => format!("{helpers} devices"),
    };
    match (by_hub, helpers) {
        (false, 0) if state.hub_can_wake => Err(WakeError::NotSent),
        (false, 0) => Err(WakeError::NoHelper),
        (true, 0) => Ok("Sent by the Hub.".to_owned()),
        (true, _) => Ok(format!("Sent by the Hub and {devices}.")),
        (false, _) => Ok(format!("Sent by {devices}.")),
    }
}

/// Asks the connected agents to send the packet and counts those that did.
async fn send_from_helpers(state: &OpsControlState, asset_id: &str, mac_address: &str) -> usize {
    let agents = state.agents.list_connected_agents().into_iter();
    let helpers = agents
        .filter(|agent| agent.asset_id != asset_id)
        .filter(|agent| {
            agent
                .capabilities
                .iter()
                .any(|word| word == WAKE_CAPABILITY)
        });
    let mut asked = JoinSet::new();
    for helper in helpers.take(MAX_HELPERS) {
        let devices = state.devices.clone();
        let command = format!("sysop.power.wake:{mac_address}");
        asked.spawn(async move {
            let doing = "send the wake-up packet";
            let answer = devices.run_within(&helper.asset_id, doing, &command, HELPER_LIMIT);
            answer.await.is_ok()
        });
    }
    let sent = asked.join_all().await;
    sent.into_iter().filter(|sent| *sent).count()
}

async fn send_from_hub(mac_address: &str) -> io::Result<()> {
    let mac = parse_mac_address(mac_address).map_err(io::Error::other)?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;
    let to = (Ipv4Addr::BROADCAST, WAKE_PORT);
    socket.send_to(&build_magic_packet(mac), to).await?;
    Ok(())
}
