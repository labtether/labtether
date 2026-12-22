//! The VNC server on this device.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::time::timeout;

use super::CONNECT_TIMEOUT;

const GREETING: &[u8] = b"RFB ";

/// Reads the setting: a port, or an address of this device with a port.
pub fn screen_server(setting: &str) -> Result<SocketAddr, String> {
    let text = setting.trim().to_ascii_lowercase();
    let text = match text.strip_prefix("localhost:") {
        Some(port) => port.to_owned(),
        None => text,
    };
    let address = match text.parse::<u16>() {
        Ok(port) => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
        Err(_) => text
            .parse()
            .map_err(|_| format!("{setting:?} is not an address such as 127.0.0.1:5900"))?,
    };
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err(format!(
            "{setting:?} is not on this device; use an address such as 127.0.0.1:5900"
        ));
    }
    Ok(address)
}

/// Linux says which ports are open. Elsewhere a server that answered once counts as running
/// until a connection fails.
#[cfg(target_os = "linux")]
pub fn is_listening(port: u16) -> bool {
    labtether_agent_platform::proc_net::read_listening_tcp_ports("/proc".as_ref()).contains(&port)
}

#[cfg(not(target_os = "linux"))]
pub const fn is_listening(_port: u16) -> bool {
    true
}

/// A VNC server speaks first and starts with "RFB ".
pub async fn greets(server: SocketAddr) -> bool {
    let greeting = async {
        let mut stream = TcpStream::connect(server).await?;
        let mut start = [0_u8; GREETING.len()];
        stream.read_exact(&mut start).await?;
        std::io::Result::Ok(start == GREETING)
    };
    matches!(timeout(CONNECT_TIMEOUT, greeting).await, Ok(Ok(true)))
}
