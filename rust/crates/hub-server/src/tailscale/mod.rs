//! Pure-Rust Tailscale LocalAPI client, automatic `.ts.net` PQ TLS 1.3 certificate hot-reload,
//! and live Serve / Funnel configuration manager.

mod certs;
pub mod localapi;
pub mod manager;
mod routes;

use std::path::PathBuf;

use labtether_client_core::tailscale::FUNNEL_PORTS;

pub use certs::{TailscaleHandle, start_tailscale_tls};
pub use labtether_client_core::tailscale::{TailscaleServeMode, TailscaleServeUpdate};
pub use localapi::{DEFAULT_TAILSCALE_SOCKET, LocalApiClient, ServeConfig};
pub use manager::TailscaleManager;
pub use routes::tailscale_router;

/// Runtime settings controlling how the Hub talks to `tailscaled` and exposes itself via Serve/Funnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleConfig {
    /// Unix socket path (default `/var/run/tailscale/tailscaled.sock`) or loopback `http://127.0.0.1:<port>`.
    pub socket: String,
    /// Local TCP port where the Hub itself is listening.
    pub target_port: u16,
    /// Whether the Hub's local listener speaks TLS.
    pub hub_tls_enabled: bool,
    /// Whether Tailscale forwards raw TLS directly to the Hub (`LABTETHER_TLS_MODE=tailscale`)
    /// so clients keep end-to-end PQ TLS 1.3 (`X25519MLKEM768`).
    pub tls_passthrough: bool,
    /// Cache directory for `.ts.net` cert/key PEM files when `LABTETHER_TLS_MODE=tailscale`.
    pub cache_dir: Option<PathBuf>,
    /// Optional startup Serve/Funnel mode requested via `LABTETHER_TAILSCALE_SERVE`.
    pub initial_mode: Option<TailscaleServeMode>,
    /// External HTTPS port (`443`, `8443`, or `10000`).
    pub initial_port: u16,
}

impl Default for TailscaleConfig {
    fn default() -> Self {
        Self {
            socket: DEFAULT_TAILSCALE_SOCKET.to_owned(),
            target_port: 8443,
            hub_tls_enabled: true,
            tls_passthrough: false,
            cache_dir: None,
            initial_mode: None,
            initial_port: 443,
        }
    }
}

/// Errors produced when talking to Tailscale's LocalAPI.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TailscaleError {
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    InvalidConfig(String),
    #[error("Tailscale LocalAPI error (HTTP {status}): {detail}")]
    Api { status: u16, detail: String },
    #[error("Tailscale LocalAPI decode error: {0}")]
    Decode(String),
}

/// Validates that `port` is one of Tailscale Funnel's allowed HTTPS ports (`443`, `8443`, `10000`).
pub fn validate_funnel_port(port: u16) -> Result<u16, String> {
    if FUNNEL_PORTS.contains(&port) {
        Ok(port)
    } else {
        Err(format!(
            "Tailscale Funnel port must be 443, 8443, or 10000 (got {port})."
        ))
    }
}

/// Formats the public/tailnet HTTPS URL for `dns_name` and `port`.
pub fn format_tailscale_url(dns_name: &str, port: u16) -> String {
    if port == 443 {
        format!("https://{dns_name}")
    } else {
        format!("https://{dns_name}:{port}")
    }
}
