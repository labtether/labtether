//! Tailscale Serve and Funnel runtime configuration manager.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use labtether_client_core::tailscale::{
    FUNNEL_PORTS, TailscaleServeMode, TailscaleServeUpdate, TailscaleStatus,
};
use labtether_hub_core::TokenRegistry;

use super::localapi::{
    HttpHandler, LocalApiClient, LocalStatus, ServeConfig, TcpPortHandler, WebServerConfig,
};
use super::{TailscaleConfig, format_tailscale_url, validate_funnel_port};
use crate::audit_log::AuditLog;
use crate::http_util::ApiError;

#[derive(Debug, Clone, Default)]
struct TailscaleRuntime {
    config: TailscaleConfig,
    managed_port: Option<u16>,
    tls_cert_managed: bool,
    cert_expires_unix: Option<i64>,
    last_tls_error: Option<String>,
}

/// Shared runtime controller for Tailscale LocalAPI inspection and Serve/Funnel routing.
#[derive(Clone)]
pub struct TailscaleManager {
    api_tokens: Arc<TokenRegistry>,
    audit: AuditLog,
    state: Arc<RwLock<TailscaleRuntime>>,
}

impl TailscaleManager {
    pub fn new(api_tokens: Arc<TokenRegistry>, audit: AuditLog) -> Self {
        Self {
            api_tokens,
            audit,
            state: Arc::default(),
        }
    }

    pub(super) fn api_tokens(&self) -> &Arc<TokenRegistry> {
        &self.api_tokens
    }

    /// Updates runtime socket, local port, TLS mode, and cache dir (called once on Hub startup).
    pub fn configure(&self, config: TailscaleConfig) {
        let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
        guard.config = config;
    }

    pub fn config(&self) -> TailscaleConfig {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .config
            .clone()
    }

    pub(super) fn cert_expires_unix(&self) -> Option<i64> {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .cert_expires_unix
    }

    pub(super) fn record_cert_state(
        &self,
        managed: bool,
        expires_unix: Option<i64>,
        error: Option<String>,
    ) {
        let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
        guard.tls_cert_managed = managed;
        guard.cert_expires_unix = expires_unix;
        guard.last_tls_error = error;
    }

    /// Queries the local `tailscaled` daemon live and reports current Serve/Funnel exposure.
    pub async fn status(&self) -> TailscaleStatus {
        let snapshot = self
            .state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let client = match LocalApiClient::new(&snapshot.config.socket) {
            Ok(client) => client,
            Err(err) => return unavailable_status(&snapshot, err.to_string()),
        };
        let local = match client.status().await {
            Ok(status) => status,
            Err(err) => return unavailable_status(&snapshot, err.to_string()),
        };
        let serve_cfg = client.get_serve_config().await.unwrap_or_default();
        build_status(&snapshot, &local, &serve_cfg)
    }

    /// Updates Tailscale Serve/Funnel mode (`off`, `serve`, or `funnel`) and external port live.
    pub async fn apply_serve(
        &self,
        actor: &str,
        update: TailscaleServeUpdate,
    ) -> Result<TailscaleStatus, ApiError> {
        validate_funnel_port(update.port).map_err(|msg| ApiError::bad_request(msg).at("port"))?;
        let snapshot = self
            .state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let client = LocalApiClient::new(&snapshot.config.socket)
            .map_err(|err| ApiError::conflict(err.to_string()))?;
        let local = client
            .status()
            .await
            .map_err(|err| ApiError::conflict(err.to_string()))?;

        if local.backend_state != "Running" {
            return Err(ApiError::conflict(format!(
                "Tailscale is not running (state: {}). Sign in to Tailscale on this host first.",
                local.backend_state
            )));
        }
        let Some(dns_name) = local.dns_name() else {
            return Err(ApiError::conflict(
                "This Tailscale node has no MagicDNS hostname yet. Enable MagicDNS in the Tailscale admin console.",
            ));
        };
        if update.mode == TailscaleServeMode::Funnel && !local.has_funnel() {
            return Err(ApiError::conflict(
                "Tailscale Funnel is not enabled for this node. Allow the funnel attribute in your Tailscale ACL policy first.",
            ));
        }
        if update.mode != TailscaleServeMode::Off && !local.has_https() {
            return Err(ApiError::conflict(
                "Tailscale HTTPS certificates are disabled on this tailnet. Enable HTTPS in Tailscale DNS settings first.",
            ));
        }

        let mut serve_cfg = client
            .get_serve_config()
            .await
            .map_err(|err| ApiError::bad_gateway(err.to_string()))?;

        let prev_ports: Vec<u16> = snapshot
            .managed_port
            .into_iter()
            .chain(
                detect_hub_exposure(&serve_cfg, &dns_name, snapshot.config.target_port)
                    .map(|(_, port)| port),
            )
            .collect();
        for old_port in prev_ports {
            clear_port(&mut serve_cfg, &dns_name, old_port);
        }

        if update.mode != TailscaleServeMode::Off {
            write_port_entry(&mut serve_cfg, &snapshot.config, &dns_name, update);
        }

        client
            .set_serve_config(&serve_cfg)
            .await
            .map_err(|err| ApiError::bad_gateway(err.to_string()))?;

        {
            let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
            guard.managed_port = (update.mode != TailscaleServeMode::Off).then_some(update.port);
        }

        let summary = match update.mode {
            TailscaleServeMode::Off => "disabled".to_owned(),
            TailscaleServeMode::Serve => {
                format!("serve on {}", format_tailscale_url(&dns_name, update.port))
            }
            TailscaleServeMode::Funnel => {
                format!("funnel on {}", format_tailscale_url(&dns_name, update.port))
            }
        };
        self.audit
            .record_for(
                actor,
                "tailscale.serve.updated",
                &dns_name,
                "applied",
                &summary,
            )
            .await;

        let fresh = self
            .state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Ok(build_status(&fresh, &local, &serve_cfg))
    }
}

fn write_port_entry(
    serve_cfg: &mut ServeConfig,
    cfg: &TailscaleConfig,
    dns_name: &str,
    update: TailscaleServeUpdate,
) {
    let port_key = update.port.to_string();
    let host_port = format!("{dns_name}:{}", update.port);
    if cfg.tls_passthrough {
        serve_cfg.tcp.insert(
            port_key,
            TcpPortHandler {
                https: false,
                tcp_forward: format!("127.0.0.1:{}", cfg.target_port),
                extra: BTreeMap::new(),
            },
        );
        serve_cfg.web.remove(&host_port);
    } else {
        let upstream = if cfg.hub_tls_enabled {
            format!("https+insecure://127.0.0.1:{}", cfg.target_port)
        } else {
            format!("http://127.0.0.1:{}", cfg.target_port)
        };
        serve_cfg.tcp.insert(
            port_key,
            TcpPortHandler {
                https: true,
                tcp_forward: String::new(),
                extra: BTreeMap::new(),
            },
        );
        let mut handlers = BTreeMap::new();
        handlers.insert(
            "/".to_owned(),
            HttpHandler {
                proxy: upstream,
                extra: BTreeMap::new(),
            },
        );
        serve_cfg.web.insert(
            host_port.clone(),
            WebServerConfig {
                handlers,
                extra: BTreeMap::new(),
            },
        );
    }
    if update.mode == TailscaleServeMode::Funnel {
        serve_cfg.allow_funnel.insert(host_port, true);
    } else {
        serve_cfg.allow_funnel.remove(&host_port);
    }
}

fn unavailable_status(snap: &TailscaleRuntime, error: String) -> TailscaleStatus {
    TailscaleStatus {
        available: false,
        backend_state: "Unavailable".to_owned(),
        dns_name: None,
        tailscale_ips: Vec::new(),
        https_available: false,
        funnel_available: false,
        serve_mode: TailscaleServeMode::Off,
        port: snap.managed_port.unwrap_or(snap.config.initial_port),
        url: None,
        tls_passthrough: snap.config.tls_passthrough,
        tls_cert_managed: snap.tls_cert_managed,
        cert_expires_unix: snap.cert_expires_unix,
        error: Some(error),
    }
}

fn build_status(
    snap: &TailscaleRuntime,
    local: &LocalStatus,
    serve_cfg: &ServeConfig,
) -> TailscaleStatus {
    let dns_name = local.dns_name();
    let detected = dns_name
        .as_deref()
        .and_then(|dns| detect_hub_exposure(serve_cfg, dns, snap.config.target_port));
    let (serve_mode, port) = detected.unwrap_or((
        TailscaleServeMode::Off,
        snap.managed_port.unwrap_or(snap.config.initial_port),
    ));
    let url = match (serve_mode, dns_name.as_deref()) {
        (TailscaleServeMode::Off, _) | (_, None) => None,
        (_, Some(dns)) => Some(format_tailscale_url(dns, port)),
    };
    let error = if local.backend_state != "Running" {
        Some(format!(
            "Tailscale state is '{}'. Sign in on the host first.",
            local.backend_state
        ))
    } else {
        snap.last_tls_error.clone()
    };
    TailscaleStatus {
        available: true,
        backend_state: local.backend_state.clone(),
        dns_name,
        tailscale_ips: local.tailscale_ips(),
        https_available: local.has_https(),
        funnel_available: local.has_funnel(),
        serve_mode,
        port,
        url,
        tls_passthrough: snap.config.tls_passthrough,
        tls_cert_managed: snap.tls_cert_managed,
        cert_expires_unix: snap.cert_expires_unix,
        error,
    }
}

fn detect_hub_exposure(
    cfg: &ServeConfig,
    dns_name: &str,
    target_port: u16,
) -> Option<(TailscaleServeMode, u16)> {
    let target_suffix = format!(":{target_port}");
    for port in FUNNEL_PORTS {
        let port_key = port.to_string();
        let host_port = format!("{dns_name}:{port}");
        let tcp_match = cfg
            .tcp
            .get(&port_key)
            .is_some_and(|h| h.tcp_forward.ends_with(&target_suffix));
        let web_match = cfg
            .web
            .get(&host_port)
            .and_then(|w| w.handlers.get("/"))
            .is_some_and(|h| h.proxy.ends_with(&target_suffix));
        if tcp_match || web_match {
            let mode = if cfg.allow_funnel.get(&host_port).copied().unwrap_or(false) {
                TailscaleServeMode::Funnel
            } else {
                TailscaleServeMode::Serve
            };
            return Some((mode, port));
        }
    }
    None
}

fn clear_port(cfg: &mut ServeConfig, dns_name: &str, port: u16) {
    let port_key = port.to_string();
    let host_port = format!("{dns_name}:{port}");
    cfg.tcp.remove(&port_key);
    cfg.web.remove(&host_port);
    cfg.allow_funnel.remove(&host_port);
}
