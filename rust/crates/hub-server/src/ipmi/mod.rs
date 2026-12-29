//! Pure-Rust IPMI 2.0 RMCP+ Serial over LAN (SOL) client over UDP.
//!
//! Supports RMCP+ Cipher Suite 17 (`RAKP-HMAC-SHA256` / `HMAC-SHA256-128` / `AES-CBC-128`)
//! with automatic fallback to Cipher Suite 3 (`RAKP-HMAC-SHA1` / `HMAC-SHA1-96` / `AES-CBC-128`),
//! powered exclusively by `aws-lc-rs` with zero `unsafe` code.

pub mod crypto;
pub mod rmcp;
pub mod sol;

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::{UdpSocket, lookup_host};
use tokio::sync::mpsc;
use tokio::time::timeout;

pub use crypto::CipherSuite;
pub use sol::{SolChannels, SolSession};

const DNS_TIMEOUT: Duration = Duration::from_secs(4);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

/// Connection parameters for an IPMI 2.0 RMCP+ BMC endpoint. `Debug` redacts `password`.
#[derive(Clone, PartialEq, Eq)]
pub struct IpmiConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    /// `0` = auto (try Suite 17 then Suite 3), `17` = SHA256+AES128, `3` = SHA1+AES128.
    pub cipher_suite: u8,
}

impl fmt::Debug for IpmiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpmiConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field("cipher_suite", &self.cipher_suite)
            .finish()
    }
}

/// Summary returned by [`test_bmc`] when RMCP+ authentication and `Get Device ID` succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BmcTestInfo {
    pub suite: CipherSuite,
    pub device_id: u8,
    pub firmware_major: u8,
    pub firmware_minor_bcd: u8,
    pub ipmi_version: String,
}

/// Structured IPMI RMCP+ / SOL error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IpmiError {
    #[error("{0}")]
    InvalidConfig(String),
    #[error("BMC could not be resolved: {0}")]
    Dns(String),
    #[error("No answer from BMC.")]
    Timeout,
    #[error("BMC rejected the username or password.")]
    Unauthorized,
    #[error("BMC rejected cipher suite {0}.")]
    UnsupportedSuite(u8),
    #[error("IPMI protocol error: {0}")]
    Protocol(String),
    #[error("IPMI UDP transport error: {0}")]
    Transport(String),
}

impl IpmiConfig {
    /// Returns the ordered list of RMCP+ cipher suites to attempt.
    pub fn candidate_suites(&self) -> Result<Vec<CipherSuite>, IpmiError> {
        match self.cipher_suite {
            0 => Ok(vec![CipherSuite::Sha256Aes128, CipherSuite::Sha1Aes128]),
            17 => Ok(vec![CipherSuite::Sha256Aes128]),
            3 => Ok(vec![CipherSuite::Sha1Aes128]),
            other => Err(IpmiError::InvalidConfig(format!(
                "unsupported IPMI cipher suite {other} (expected 0, 3, or 17)"
            ))),
        }
    }

    pub fn validate(&self) -> Result<(), IpmiError> {
        if self.host.trim().is_empty() {
            return Err(IpmiError::InvalidConfig("Enter a BMC host.".to_owned()));
        }
        if self.port == 0 {
            return Err(IpmiError::InvalidConfig(
                "Enter a valid UDP port.".to_owned(),
            ));
        }
        if self.username.len() > 16 {
            return Err(IpmiError::InvalidConfig(
                "IPMI usernames can be at most 16 bytes.".to_owned(),
            ));
        }
        if self.password.len() > 20 {
            return Err(IpmiError::InvalidConfig(
                "IPMI 2.0 passwords can be at most 20 bytes.".to_owned(),
            ));
        }
        let _ = self.candidate_suites()?;
        Ok(())
    }
}

/// Resolves the BMC UDP address and verifies it passes LabTether's target safety check.
pub async fn resolve_bmc_addr(host: &str, port: u16) -> Result<SocketAddr, IpmiError> {
    let trimmed = host.trim().trim_matches(['[', ']']);
    let addrs: Vec<SocketAddr> = timeout(DNS_TIMEOUT, lookup_host((trimmed, port)))
        .await
        .map_err(|_| IpmiError::Dns(format!("timed out looking up {trimmed}")))?
        .map_err(|err| IpmiError::Dns(err.to_string()))?
        .collect();
    let Some(first) = addrs.into_iter().next() else {
        return Err(IpmiError::Dns(format!("no address found for {trimmed}")));
    };
    labtether_hub_core::automation::validate_resolved_ip(first.ip(), true).map_err(|_| {
        IpmiError::InvalidConfig("The Hub cannot connect to this address.".to_owned())
    })?;
    Ok(first)
}

pub(crate) async fn bind_connected_udp(peer: SocketAddr) -> Result<UdpSocket, IpmiError> {
    let bind_addr: SocketAddr = if peer.is_ipv6() {
        "[::]:0".parse().expect("ipv6 unspecified")
    } else {
        "0.0.0.0:0".parse().expect("ipv4 unspecified")
    };
    let sock = UdpSocket::bind(bind_addr)
        .await
        .map_err(|err| IpmiError::Transport(err.to_string()))?;
    sock.connect(peer)
        .await
        .map_err(|err| IpmiError::Transport(err.to_string()))?;
    Ok(sock)
}

/// Tests RMCP+ authentication and queries `Get Device ID`, then closes the session cleanly.
pub async fn test_bmc(cfg: &IpmiConfig) -> Result<BmcTestInfo, IpmiError> {
    cfg.validate()?;
    let peer = resolve_bmc_addr(&cfg.host, cfg.port).await?;
    let mut session = timeout(CONNECT_TIMEOUT, rmcp::open_authenticated_session(peer, cfg))
        .await
        .map_err(|_| IpmiError::Timeout)??;
    let info = session.get_device_id().await;
    let _ = session.close().await;
    info
}

/// Opens an authenticated RMCP+ session, activates SOL, and spawns the live UDP I/O pump.
pub async fn open_sol(
    cfg: &IpmiConfig,
    output_tx: mpsc::UnboundedSender<Vec<u8>>,
    closed_tx: tokio::sync::oneshot::Sender<String>,
) -> Result<SolSession, IpmiError> {
    cfg.validate()?;
    let peer = resolve_bmc_addr(&cfg.host, cfg.port).await?;
    let mut session = timeout(CONNECT_TIMEOUT, rmcp::open_authenticated_session(peer, cfg))
        .await
        .map_err(|_| IpmiError::Timeout)??;
    let max_outbound = match session.activate_sol().await {
        Ok(max) => max,
        Err(err) => {
            let _ = session.close().await;
            return Err(err);
        }
    };
    Ok(sol::spawn_sol_session(
        session,
        max_outbound,
        output_tx,
        closed_tx,
    ))
}
