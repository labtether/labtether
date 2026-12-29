//! Tailscale Serve and Funnel status and configuration DTOs and client calls.

use http::Method;
use serde::{Deserialize, Serialize};

use crate::{ClientError, HubClient};

/// Hub API route for inspecting and configuring Tailscale Serve / Funnel.
pub const TAILSCALE_SETTINGS_PATH: &str = "api/v2/settings/tailscale";

/// External TCP/HTTPS ports supported by Tailscale Funnel.
pub const FUNNEL_PORTS: [u16; 3] = [443, 8443, 10_000];

/// How the Hub is exposed through the local Tailscale daemon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TailscaleServeMode {
    /// Do not publish the Hub via Tailscale Serve or Funnel.
    #[default]
    Off,
    /// Expose the Hub privately to your tailnet (`tailscale serve`).
    Serve,
    /// Expose the Hub publicly over HTTPS on the internet (`tailscale funnel`).
    Funnel,
}

impl TailscaleServeMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::Serve, Self::Funnel];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Serve => "serve",
            Self::Funnel => "funnel",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Serve => "Tailnet only (Serve)",
            Self::Funnel => "Public HTTPS (Funnel)",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "disabled" | "none" => Some(Self::Off),
            "serve" | "tailnet" => Some(Self::Serve),
            "funnel" | "public" => Some(Self::Funnel),
            _ => None,
        }
    }
}

/// Live Tailscale status and Serve/Funnel configuration reported by the Hub.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleStatus {
    /// Whether the Hub reached the local Tailscale daemon (`tailscaled`) socket.
    #[serde(default)]
    pub available: bool,
    /// Tailscale backend state (for example `"Running"`, `"NeedsLogin"`, or `"Unavailable"`).
    #[serde(default)]
    pub backend_state: String,
    /// MagicDNS hostname of this node without trailing dot (for example `hub.tailnet.ts.net`).
    #[serde(default)]
    pub dns_name: Option<String>,
    /// Tailnet IP addresses assigned to this node.
    #[serde(default)]
    pub tailscale_ips: Vec<String>,
    /// Whether MagicDNS HTTPS certificates are enabled on this tailnet.
    #[serde(default)]
    pub https_available: bool,
    /// Whether Tailscale Funnel is permitted for this node by the tailnet ACL policy.
    #[serde(default)]
    pub funnel_available: bool,
    /// Currently active exposure mode for the Hub.
    #[serde(default)]
    pub serve_mode: TailscaleServeMode,
    /// External HTTPS port configured for Serve/Funnel (`443`, `8443`, or `10000`).
    #[serde(default = "default_port")]
    pub port: u16,
    /// Reachable `https://` URL when Serve or Funnel is active.
    #[serde(default)]
    pub url: Option<String>,
    /// True when Tailscale forwards raw TLS directly to the Hub's PQ TLS 1.3 listener.
    #[serde(default)]
    pub tls_passthrough: bool,
    /// True when `LABTETHER_TLS_MODE=tailscale` hot-reloads the `.ts.net` certificate.
    #[serde(default)]
    pub tls_cert_managed: bool,
    /// Leaf certificate expiration timestamp (Unix seconds) when managed by the Hub.
    #[serde(default)]
    pub cert_expires_unix: Option<i64>,
    /// Plain-language status or setup hint when Tailscale is unavailable or misconfigured.
    #[serde(default)]
    pub error: Option<String>,
}

const fn default_port() -> u16 {
    443
}

/// Admin request to update the Hub's Tailscale Serve / Funnel exposure live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleServeUpdate {
    pub mode: TailscaleServeMode,
    #[serde(default = "default_port")]
    pub port: u16,
}

impl HubClient {
    /// Reads live Tailscale LocalAPI status and Serve/Funnel exposure from the Hub.
    pub async fn get_tailscale_status(&self) -> Result<TailscaleStatus, ClientError> {
        self.send_json(Method::GET, TAILSCALE_SETTINGS_PATH, Option::<&()>::None)
            .await
    }

    /// Updates Tailscale Serve/Funnel mode and port live without restarting the Hub.
    pub async fn set_tailscale_serve(
        &self,
        update: &TailscaleServeUpdate,
    ) -> Result<TailscaleStatus, ClientError> {
        self.send_json(Method::PUT, TAILSCALE_SETTINGS_PATH, Some(update))
            .await
    }
}
