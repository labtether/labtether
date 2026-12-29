//! Tailscale Serve and Funnel configuration dialog state.

use labtether_client_core::tailscale::{
    FUNNEL_PORTS, TailscaleServeMode, TailscaleServeUpdate, TailscaleStatus,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleForm {
    pub status: TailscaleStatus,
    pub mode: TailscaleServeMode,
    pub port: u16,
}

impl TailscaleForm {
    pub fn new(status: TailscaleStatus) -> Self {
        let port = if FUNNEL_PORTS.contains(&status.port) {
            status.port
        } else {
            443
        };
        let mode = status.serve_mode;
        Self { status, mode, port }
    }

    pub const fn update(&self) -> TailscaleServeUpdate {
        TailscaleServeUpdate {
            mode: self.mode,
            port: self.port,
        }
    }
}
